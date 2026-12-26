use minimalad_capture::{PixelRect, SelectionEdge};
use serde::{Deserialize, Serialize};

pub const MIN_SIDE: u32 = 64;
pub const MAX_SIDE: u32 = 4096;
pub const MAX_PIXELS: u64 = 4096 * 2304;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct VideoFormat {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate_bps: u32,
}

impl VideoFormat {
    /// Computes an H.264-compliant even-dimension `VideoFormat` for any captured area,
    /// scaling oversized multi-monitor captures proportionally within 4096x2304.
    pub fn for_area(width: u32, height: u32, fps: u32) -> Result<Self, String> {
        if width < MIN_SIDE || height < MIN_SIDE {
            return Err(format!(
                "Recording area must be at least {MIN_SIDE}x{MIN_SIDE}"
            ));
        }
        let fps = if fps >= 55 { 60 } else { 30 };
        let mut scale = 1.0f64;
        if width > MAX_SIDE {
            scale = scale.min(MAX_SIDE as f64 / width as f64);
        }
        if height > MAX_SIDE {
            scale = scale.min(MAX_SIDE as f64 / height as f64);
        }
        let pixels = (width as f64 * scale) * (height as f64 * scale);
        if pixels > MAX_PIXELS as f64 {
            scale *= (MAX_PIXELS as f64 / pixels).sqrt();
        }
        let mut w = ((width as f64 * scale).floor() as u32) & !1;
        let mut h = ((height as f64 * scale).floor() as u32) & !1;
        w = w.clamp(MIN_SIDE, MAX_SIDE);
        h = h.clamp(MIN_SIDE, MAX_SIDE);

        let raw_bps = (w as f64) * (h as f64) * (fps as f64) * 0.1;
        let bitrate_bps = (raw_bps.round() as u32).clamp(1_000_000, 30_000_000);
        Ok(Self {
            width: w,
            height: h,
            fps,
            bitrate_bps,
        })
    }
}

pub struct RecordingArea;

impl RecordingArea {
    /// Resizes a recording rectangle clamped to `bounds` and >= 64x64 without flipping edges.
    pub fn resize(
        rect: PixelRect,
        edge: SelectionEdge,
        dx: i32,
        dy: i32,
        bounds: PixelRect,
    ) -> PixelRect {
        let min_s = MIN_SIDE as i32;
        let mut l = rect.x;
        let mut r = rect.right();
        let mut t = rect.y;
        let mut b = rect.bottom();

        match edge {
            SelectionEdge::Left | SelectionEdge::TopLeft | SelectionEdge::BottomLeft => {
                l = (l + dx).clamp(bounds.x, r - min_s);
            }
            SelectionEdge::Right | SelectionEdge::TopRight | SelectionEdge::BottomRight => {
                r = (r + dx).clamp(l + min_s, bounds.right());
            }
            _ => {}
        }
        match edge {
            SelectionEdge::Top | SelectionEdge::TopLeft | SelectionEdge::TopRight => {
                t = (t + dy).clamp(bounds.y, b - min_s);
            }
            SelectionEdge::Bottom | SelectionEdge::BottomLeft | SelectionEdge::BottomRight => {
                b = (b + dy).clamp(t + min_s, bounds.bottom());
            }
            _ => {}
        }
        PixelRect::new(l, t, r - l, b - t)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn video_format_scales_and_clamps_bitrate() {
        assert!(VideoFormat::for_area(63, 100, 30).is_err());
        let f1080 = VideoFormat::for_area(1920, 1080, 30).unwrap();
        assert_eq!((f1080.width, f1080.height, f1080.fps), (1920, 1080, 30));
        assert!((5_000_000..=8_000_000).contains(&f1080.bitrate_bps));

        let fodd = VideoFormat::for_area(65, 65, 30).unwrap();
        assert_eq!((fodd.width, fodd.height), (64, 64));
        assert_eq!(fodd.bitrate_bps, 1_000_000);

        let fwide = VideoFormat::for_area(7680, 2160, 30).unwrap();
        assert!(fwide.width <= MAX_SIDE);
        assert!((fwide.width as u64) * (fwide.height as u64) <= MAX_PIXELS);
        assert_eq!(fwide.width % 2, 0);
        assert_eq!(fwide.height % 2, 0);

        let f60 = VideoFormat::for_area(1920, 1080, 60).unwrap();
        assert_eq!(f60.fps, 60);
    }
}
