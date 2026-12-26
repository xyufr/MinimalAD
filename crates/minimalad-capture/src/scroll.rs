use crate::simd_ops::row_abs_diff;
use flate2::Compression;
use flate2::read::DeflateDecoder;
use flate2::write::DeflateEncoder;
use std::io::{Read, Write};

/// Safety limit matching C# `ScrollPicture.MaxImagePixels`: images above 50M pixels export as PDF only.
pub const MAX_IMAGE_PIXELS: u64 = 50_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollStep {
    Added,
    Unchanged,
    NoOverlap,
    Partial,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollMismatch {
    ContentChanged,
    ScrolledUp,
    Unknown,
}

struct StripPart {
    rows: u32,
    raw: Option<Vec<u8>>,
    compressed: Option<Vec<u8>>,
}

impl StripPart {
    fn from_raw(rows: u32, data: Vec<u8>) -> Self {
        Self {
            rows,
            raw: Some(data),
            compressed: None,
        }
    }

    fn compress(&mut self) {
        if let Some(raw) = self.raw.take() {
            let mut enc = DeflateEncoder::new(Vec::new(), Compression::fast());
            if enc.write_all(&raw).is_ok()
                && let Ok(c) = enc.finish()
            {
                self.compressed = Some(c);
            } else {
                self.raw = Some(raw);
            }
        }
    }

    fn materialize(&self) -> Vec<u8> {
        if let Some(r) = &self.raw {
            return r.clone();
        }
        if let Some(c) = &self.compressed {
            let mut dec = DeflateDecoder::new(c.as_slice());
            let mut out = Vec::new();
            let _ = dec.read_to_end(&mut out);
            return out;
        }
        Vec::new()
    }
}

/// High-performance tile/strip-compressed scrolling screenshot stitcher using SIMD row SAD matching,
/// fixed header/footer detection, and low-RAM deflate compression for older strips.
pub struct ScrollStitcher {
    width: u32,
    frame_height: u32,
    total_height: u32,
    fixed_top: u32,
    fixed_bottom: u32,
    last_frame: Vec<u8>,
    parts: Vec<StripPart>,
}

impl ScrollStitcher {
    pub fn new(width: u32, frame_height: u32, first_frame: Vec<u8>) -> Self {
        let mut s = Self {
            width,
            frame_height,
            total_height: frame_height,
            fixed_top: 0,
            fixed_bottom: 0,
            last_frame: first_frame.clone(),
            parts: vec![StripPart::from_raw(frame_height, first_frame)],
        };
        s.compress_old_parts();
        s
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn total_height(&self) -> u32 {
        self.total_height
    }

    pub fn exceeds_image_limit(&self) -> bool {
        (self.width as u64) * (self.total_height as u64) > MAX_IMAGE_PIXELS
    }

    /// Attempts to stitch a newly captured scrolling frame onto the bottom.
    pub fn add_frame(&mut self, next_frame: &[u8]) -> ScrollStep {
        let stride = (self.width * 4) as usize;
        if next_frame.len() != stride * self.frame_height as usize {
            return ScrollStep::NoOverlap;
        }

        // Check if identical to previous frame
        let total_diff = row_abs_diff(&self.last_frame, next_frame);
        let avg_diff_per_byte = total_diff as f64 / next_frame.len().max(1) as f64;
        if avg_diff_per_byte < 0.8 {
            return ScrollStep::Unchanged;
        }

        // Detect fixed top header and bottom footer rows
        let mut ftop = 0u32;
        while ftop < self.frame_height / 3 {
            let off = ftop as usize * stride;
            let d = row_abs_diff(
                &self.last_frame[off..off + stride],
                &next_frame[off..off + stride],
            );
            if d as f64 / stride as f64 > 2.0 {
                break;
            }
            ftop += 1;
        }
        let mut fbot = 0u32;
        while fbot < self.frame_height / 3 {
            let row = (self.frame_height - 1 - fbot) as usize;
            let off = row * stride;
            let d = row_abs_diff(
                &self.last_frame[off..off + stride],
                &next_frame[off..off + stride],
            );
            if d as f64 / stride as f64 > 2.0 {
                break;
            }
            fbot += 1;
        }
        self.fixed_top = self.fixed_top.max(ftop);
        self.fixed_bottom = self.fixed_bottom.max(fbot);

        let content_top = self.fixed_top.min(self.frame_height / 2);
        let content_bot = self.frame_height.saturating_sub(self.fixed_bottom);
        if content_bot <= content_top + 16 {
            return ScrollStep::NoOverlap;
        }
        let content_h = content_bot - content_top;

        // Search downward scroll shift `s` in [2 .. content_h - 12]
        let mut best_shift = 0u32;
        let mut best_score = f64::MAX;

        // Coarse-to-fine search using SIMD row_abs_diff
        let sample_rows = 16usize;
        for s in 2..content_h.saturating_sub(12) {
            let overlap = content_h - s;
            let step = (overlap as usize / sample_rows).max(1);
            let mut sum_err = 0u64;
            let mut bytes_checked = 0usize;
            let mut r = 0usize;
            while r < overlap as usize {
                let prev_row = (content_top + s) as usize + r;
                let next_row = content_top as usize + r;
                let p_off = prev_row * stride;
                let n_off = next_row * stride;
                sum_err += row_abs_diff(
                    &self.last_frame[p_off..p_off + stride],
                    &next_frame[n_off..n_off + stride],
                );
                bytes_checked += stride;
                r += step;
            }
            let mean_err = sum_err as f64 / bytes_checked.max(1) as f64;
            if mean_err < best_score {
                best_score = mean_err;
                best_shift = s;
            }
        }

        if best_shift == 0 || best_score > 14.0 {
            return ScrollStep::NoOverlap;
        }

        // Append newly revealed strip (excluding fixed bottom footer until final export)
        let new_start_row = content_bot - best_shift;
        let slice_start = new_start_row as usize * stride;
        let slice_end = content_bot as usize * stride;
        let strip = next_frame[slice_start..slice_end].to_vec();
        self.parts.push(StripPart::from_raw(best_shift, strip));
        self.total_height += best_shift;
        self.last_frame.copy_from_slice(next_frame);
        self.compress_old_parts();
        ScrollStep::Added
    }

    fn compress_old_parts(&mut self) {
        let keep_rows = self.frame_height * 2;
        let mut tail_rows = 0u32;
        for part in self.parts.iter_mut().rev() {
            if tail_rows > keep_rows {
                part.compress();
            }
            tail_rows += part.rows;
        }
    }

    /// Reconstructs the full stitched BGRA buffer (check `exceeds_image_limit()` first!).
    pub fn build_full_bgra(&self) -> Vec<u8> {
        let stride = (self.width * 4) as usize;
        let mut out = Vec::with_capacity(self.total_height as usize * stride);
        for part in &self.parts {
            out.extend_from_slice(&part.materialize());
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scroll_stitcher_reconstructs_scrolled_page() {
        let w = 120u32;
        let full_h = 400u32;
        let frame_h = 160u32;
        let stride = (w * 4) as usize;
        // Synthetic unique row patterns
        let mut page = vec![0u8; full_h as usize * stride];
        for y in 0..full_h {
            for x in 0..w {
                let off = (y as usize) * stride + (x as usize) * 4;
                page[off] = ((y * 7 + x * 3) & 0xFF) as u8;
                page[off + 1] = ((y * 13 + x * 5) & 0xFF) as u8;
                page[off + 2] = ((y * 19 + x * 11) & 0xFF) as u8;
                page[off + 3] = 255;
            }
        }
        let f0 = page[0..frame_h as usize * stride].to_vec();
        let mut stitcher = ScrollStitcher::new(w, frame_h, f0);
        let f1 = &page[60 * stride..(60 + frame_h as usize) * stride];
        assert_eq!(stitcher.add_frame(f1), ScrollStep::Added);
        assert_eq!(stitcher.total_height(), frame_h + 60);

        let f2 = &page[120 * stride..(120 + frame_h as usize) * stride];
        assert_eq!(stitcher.add_frame(f2), ScrollStep::Added);
        assert_eq!(stitcher.total_height(), frame_h + 120);
        assert_eq!(stitcher.add_frame(f2), ScrollStep::Unchanged);
    }
}
