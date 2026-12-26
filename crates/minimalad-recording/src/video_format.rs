//! Picture size and bit rate of a recording.

/// The H.264 encoder of Windows does not accept anything smaller.
pub const MIN_SIZE: i32 = 64;

// Largest picture of H.264 level 5.2, which the encoder and common players support.
const MAX_SIDE: f64 = 4096.0;
const MAX_PIXELS: f64 = 4096.0 * 2304.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FrameRate {
    #[default]
    Fps30,
    Fps60,
}

impl FrameRate {
    pub const fn per_second(self) -> u32 {
        match self {
            Self::Fps30 => 30,
            Self::Fps60 => 60,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VideoFormat {
    pub width: i32,
    pub height: i32,
    pub bit_rate: u32,
    pub frame_rate: FrameRate,
}

impl VideoFormat {
    /// Keeps the size of the area when possible, because scaling blurs text. H.264 needs even numbers, so an odd
    /// row or column is left out. Larger areas, for example several monitors, are scaled down.
    /// `None` when the area is too small for the encoder.
    pub fn for_area(width: i32, height: i32, frame_rate: FrameRate) -> Option<Self> {
        if width < MIN_SIZE || height < MIN_SIZE {
            return None;
        }
        let (w, h) = (f64::from(width), f64::from(height));
        let scale = (MAX_SIDE / w.max(h)).min((MAX_PIXELS / (w * h)).sqrt()).min(1.0);
        let even = |side: f64| ((side * scale) as i32 & !1).max(MIN_SIZE);
        let (width, height) = (even(w), even(h));
        let bits = (f64::from(width) * f64::from(height) * 30.0 * 0.1).clamp(1e6, 30e6);
        // Neighboring pictures are more alike at 60 per second, so they do not need twice the space.
        let bits = if frame_rate == FrameRate::Fps60 { bits * 1.5 } else { bits };
        Some(Self { width, height, bit_rate: bits as u32, frame_rate })
    }

    /// The part of the area that is recorded, and whether it is scaled to the size of the video.
    pub(crate) fn source_size(&self, width: i32, height: i32) -> (i32, i32) {
        if self.width < width - 1 || self.height < height - 1 { (width, height) } else { (self.width, self.height) }
    }

    /// Time of one picture in units of 100 ns.
    pub(crate) fn interval(&self) -> i64 {
        10_000_000 / i64::from(self.frame_rate.per_second())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at_30(width: i32, height: i32) -> VideoFormat {
        VideoFormat::for_area(width, height, FrameRate::Fps30).unwrap()
    }

    #[test]
    fn keeps_size_without_scaling() {
        // H.264 needs even numbers.
        for (w, h, vw, vh) in [
            (1920, 1080, 1920, 1080),
            (3840, 2160, 3840, 2160),
            (801, 603, 800, 602),
            (64, 65, 64, 64),
            (3440, 1440, 3440, 1440),
        ] {
            let format = at_30(w, h);
            assert_eq!((vw, vh), (format.width, format.height));
            assert_eq!((vw, vh), format.source_size(w, h));
        }
    }

    #[test]
    fn scales_large_areas_down_and_keeps_their_shape() {
        for (w, h) in [(7680, 2160), (5120, 2880), (2160, 7680)] {
            let format = at_30(w, h);
            assert!(format.width.max(format.height) <= 4096);
            assert!(format.width * format.height <= 4096 * 2304);
            assert_eq!(0, format.width % 2 + format.height % 2);
            assert!((f64::from(w) / f64::from(h) - f64::from(format.width) / f64::from(format.height)).abs() < 0.01);
            assert_eq!((w, h), format.source_size(w, h));
        }
    }

    #[test]
    fn rejects_areas_the_encoder_cannot_use() {
        assert_eq!(None, VideoFormat::for_area(63, 500, FrameRate::Fps30));
    }

    #[test]
    fn limits_the_bit_rate() {
        assert_eq!(1_000_000, at_30(64, 64).bit_rate);
        assert!((5_000_000..=8_000_000).contains(&at_30(1920, 1080).bit_rate));
        assert!((20_000_000..=30_000_000).contains(&at_30(4096, 2304).bit_rate));
        let fast = VideoFormat::for_area(1920, 1080, FrameRate::Fps60).unwrap();
        assert!(fast.bit_rate > at_30(1920, 1080).bit_rate);
    }
}
