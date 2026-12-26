//! The picture type shared by capture, effects, export and text recognition.

use std::sync::Arc;

use crate::error::{CaptureError, Result};
use crate::geometry::PixelRect;

/// Most pixels one contiguous picture may have: 2 GB, the same limit a .NET array has.
pub const MAX_PIXELS: usize = i32::MAX as usize / 4;

/// Alpha of an opaque BGRA pixel.
pub const OPAQUE: u32 = 0xFF00_0000;

/// Anything that can hand out rows of BGRA pixels, so that tall pictures are exported without one huge buffer.
pub trait PixelRows: Sync {
    fn width(&self) -> usize;
    fn height(&self) -> usize;
    /// Copies `rows` rows into `target`, which holds exactly that many pixels.
    fn copy_rows(&self, first_row: usize, rows: usize, target: &mut [u32]) -> Result<()>;
}

/// Opaque BGRA8 pixels from top to bottom without padding. Clones share the pixels.
#[derive(Clone)]
pub struct Bitmap {
    pixels: Arc<Vec<u32>>,
    width: usize,
    height: usize,
}

impl std::fmt::Debug for Bitmap {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Bitmap({} x {})", self.width, self.height)
    }
}

impl Bitmap {
    /// One `0xAARRGGBB` value per pixel. Alpha is expected to be 255.
    pub fn new(width: usize, height: usize, pixels: Vec<u32>) -> Result<Self> {
        if checked_size(width, height)? != pixels.len() {
            return Err(CaptureError::WrongSize);
        }
        Ok(Self { pixels: Arc::new(pixels), width, height })
    }

    /// Reads all rows of a picture into one buffer.
    pub fn from_rows(source: &dyn PixelRows, first_row: usize, rows: usize) -> Result<Self> {
        let mut pixels = allocate(source.width(), rows)?;
        source.copy_rows(first_row, rows, &mut pixels)?;
        Self::new(source.width(), rows, pixels)
    }

    pub fn width(&self) -> usize {
        self.width
    }

    pub fn height(&self) -> usize {
        self.height
    }

    /// Bytes per row.
    pub fn stride(&self) -> usize {
        self.width * 4
    }

    pub fn bounds(&self) -> PixelRect {
        PixelRect::new(0, 0, self.width as i32, self.height as i32)
    }

    pub fn pixels(&self) -> &[u32] {
        &self.pixels
    }

    /// The same memory as bytes in the order blue, green, red, alpha.
    pub fn bytes(&self) -> &[u8] {
        as_bytes(&self.pixels)
    }

    pub fn row(&self, y: usize) -> &[u32] {
        &self.pixels[y * self.width..][..self.width]
    }

    /// Red, green and blue at a position inside the picture.
    pub fn color_at(&self, x: i32, y: i32) -> Option<(u8, u8, u8)> {
        let (x, y) = (usize::try_from(x).ok()?, usize::try_from(y).ok()?);
        if x >= self.width || y >= self.height {
            return None;
        }
        let [b, g, r, _] = self.pixels[y * self.width + x].to_le_bytes();
        Some((r, g, b))
    }

    /// Copies the part of `area` that lies inside the picture. `None` when nothing does.
    pub fn crop(&self, area: PixelRect) -> Result<Option<Self>> {
        let area = area.intersect(self.bounds());
        if area.is_empty() {
            return Ok(None);
        }
        if area == self.bounds() {
            return Ok(Some(self.clone()));
        }
        let (width, height) = (area.width as usize, area.height as usize);
        let mut pixels = reserve(width * height)?;
        for y in area.y..area.bottom() {
            pixels.extend_from_slice(&self.row(y as usize)[area.x as usize..][..width]);
        }
        Self::new(width, height, pixels).map(Some)
    }

    /// The pixels for writing. Copies them first when another clone still uses them.
    pub fn make_mut(&mut self) -> &mut [u32] {
        let pixels: &mut Vec<u32> = Arc::make_mut(&mut self.pixels);
        pixels
    }

    /// The buffer itself when nothing else shares it, for reuse.
    pub fn into_pixels(self) -> Option<Vec<u32>> {
        Arc::try_unwrap(self.pixels).ok()
    }
}

impl PixelRows for Bitmap {
    fn width(&self) -> usize {
        self.width
    }

    fn height(&self) -> usize {
        self.height
    }

    fn copy_rows(&self, first_row: usize, rows: usize, target: &mut [u32]) -> Result<()> {
        let start = first_row * self.width;
        let source = self.pixels.get(start..start + rows * self.width).ok_or(CaptureError::WrongSize)?;
        if source.len() != target.len() {
            return Err(CaptureError::WrongSize);
        }
        target.copy_from_slice(source);
        Ok(())
    }
}

pub(crate) fn checked_size(width: usize, height: usize) -> Result<usize> {
    if width == 0 || height == 0 {
        return Err(CaptureError::WrongSize);
    }
    width.checked_mul(height).filter(|n| *n <= MAX_PIXELS).ok_or(CaptureError::TooLarge)
}

/// An empty buffer with room for `count` pixels. An allocation failure is an error here, not the end of the program.
pub(crate) fn reserve(count: usize) -> Result<Vec<u32>> {
    let mut pixels = Vec::new();
    pixels.try_reserve_exact(count).map_err(|_| CaptureError::OutOfMemory)?;
    Ok(pixels)
}

pub(crate) fn allocate(width: usize, height: usize) -> Result<Vec<u32>> {
    let count = checked_size(width, height)?;
    let mut pixels = reserve(count)?;
    pixels.resize(count, OPAQUE);
    Ok(pixels)
}

pub(crate) fn as_bytes(pixels: &[u32]) -> &[u8] {
    // SAFETY: every byte of a u32 is initialized, and u8 has no alignment requirement.
    unsafe { std::slice::from_raw_parts(pixels.as_ptr().cast(), size_of_val(pixels)) }
}

pub(crate) fn as_bytes_mut(pixels: &mut [u32]) -> &mut [u8] {
    // SAFETY: as in `as_bytes`, and any byte pattern is a valid u32.
    unsafe { std::slice::from_raw_parts_mut(pixels.as_mut_ptr().cast(), size_of_val(pixels)) }
}

/// Packs BGRA pixels into 24-bit BGR.
pub(crate) fn to_bgr24(source: &[u32], target: &mut [u8]) {
    for (pixel, out) in source.iter().zip(target.as_chunks_mut::<3>().0) {
        out.copy_from_slice(&pixel.to_le_bytes()[..3]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_wrong_and_huge_sizes() {
        assert!(matches!(Bitmap::new(2, 2, vec![0; 3]), Err(CaptureError::WrongSize)));
        assert!(matches!(Bitmap::new(0, 5, vec![]), Err(CaptureError::WrongSize)));
        assert!(matches!(allocate(100_000, 100_000), Err(CaptureError::TooLarge)));
        assert!(matches!(allocate(usize::MAX, 2), Err(CaptureError::TooLarge)));
    }

    #[test]
    fn crops_and_shares() {
        let image = Bitmap::new(4, 3, (0..12).collect()).unwrap();
        let part = image.crop(PixelRect::new(2, 1, 10, 10)).unwrap().unwrap();
        assert_eq!((part.width(), part.height()), (2, 2));
        assert_eq!(part.pixels(), [6, 7, 10, 11]);
        assert!(image.crop(PixelRect::new(4, 0, 5, 5)).unwrap().is_none());

        let mut copy = image.clone();
        assert!(std::ptr::eq(copy.pixels(), image.pixels()));
        copy.make_mut()[0] = 99;
        assert_eq!(image.pixels()[0], 0);
        assert_eq!(Bitmap::new(1, 1, vec![0xFF11_2233]).unwrap().color_at(0, 0), Some((0x11, 0x22, 0x33)));
        assert_eq!(image.color_at(-1, 0), None);
    }
}
