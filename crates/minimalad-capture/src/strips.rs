//! Storage for a picture that grows downward: strips of a fixed number of rows, compressed once they are final.

use std::sync::Arc;

use parking_lot::Mutex;

use crate::bitmap::{self, OPAQUE};
use crate::compress::{compress, decompress};
use crate::error::{CaptureError, Result};

pub const STRIP_ROWS: usize = 256;
/// Unpacked strips kept for reading. One for each thread of a PDF export, which all read in order.
const CACHED: usize = 4;

enum Strip {
    Raw(Vec<u32>),
    Packed(Vec<u8>),
}

pub struct Strips {
    width: usize,
    height: usize,
    strips: Vec<Strip>,
    /// Strips before this one were already looked at for compression.
    settled: usize,
    /// Most recently used last.
    unpacked: Mutex<Vec<(usize, Arc<Vec<u32>>)>>,
}

impl Strips {
    pub fn new(width: usize) -> Self {
        Self { width, height: 0, strips: Vec::new(), settled: 0, unpacked: Mutex::default() }
    }

    pub fn height(&self) -> usize {
        self.height
    }

    /// Adds rows at the bottom.
    pub fn append(&mut self, mut pixels: &[u32]) -> Result<()> {
        let full = STRIP_ROWS * self.width;
        while !pixels.is_empty() {
            if self.height.is_multiple_of(STRIP_ROWS) {
                self.strips.push(Strip::Raw(bitmap::reserve(full)?));
            }
            let last = self.strips.len() - 1;
            let raw = self.raw(last)?;
            let (now, later) = pixels.split_at((full - raw.len()).min(pixels.len()));
            raw.extend_from_slice(now);
            self.height += now.len() / self.width;
            pixels = later;
        }
        Ok(())
    }

    pub fn remove_bottom(&mut self, rows: usize) -> Result<()> {
        self.height -= rows.min(self.height);
        self.strips.truncate(self.height.div_ceil(STRIP_ROWS));
        self.settled = self.settled.min(self.strips.len());
        self.unpacked.get_mut().retain(|(index, _)| *index < self.height / STRIP_ROWS);
        let rest = self.height % STRIP_ROWS * self.width;
        if rest > 0 {
            let last = self.strips.len() - 1;
            self.raw(last)?.truncate(rest);
        }
        Ok(())
    }

    /// Compresses the strips that lie completely above `row`, which will not change any more.
    pub fn settle(&mut self, row: usize) {
        while (self.settled + 1) * STRIP_ROWS <= row.min(self.height) {
            if let Strip::Raw(pixels) = &self.strips[self.settled]
                && let Ok(Some(packed)) = compress(bitmap::as_bytes(pixels))
            {
                self.strips[self.settled] = Strip::Packed(packed);
            }
            self.settled += 1;
        }
    }

    /// The pixels of a strip for changing them.
    fn raw(&mut self, index: usize) -> Result<&mut Vec<u32>> {
        if let Strip::Packed(packed) = &self.strips[index] {
            let pixels = unpack(packed, self.width)?;
            self.strips[index] = Strip::Raw(pixels);
            self.settled = self.settled.min(index);
        }
        match &mut self.strips[index] {
            Strip::Raw(pixels) => Ok(pixels),
            Strip::Packed(_) => Err(CaptureError::WrongSize),
        }
    }

    pub fn copy_rows(&self, first: usize, rows: usize, target: &mut [u32]) -> Result<()> {
        if first + rows > self.height || target.len() != rows * self.width {
            return Err(CaptureError::WrongSize);
        }
        let mut row = first;
        let mut rest = target;
        while !rest.is_empty() {
            let (index, skip) = (row / STRIP_ROWS, row % STRIP_ROWS);
            let count = (STRIP_ROWS - skip).min(rest.len() / self.width);
            let (now, later) = rest.split_at_mut(count * self.width);
            let part = skip * self.width..(skip + count) * self.width;
            match &self.strips[index] {
                Strip::Raw(pixels) => now.copy_from_slice(&pixels[part]),
                // Straight into the target when it takes the whole strip.
                Strip::Packed(packed) if count == STRIP_ROWS => decompress(packed, bitmap::as_bytes_mut(now))?,
                Strip::Packed(packed) => now.copy_from_slice(&self.unpacked(index, packed)?[part]),
            }
            rest = later;
            row += count;
        }
        Ok(())
    }

    fn unpacked(&self, index: usize, packed: &[u8]) -> Result<Arc<Vec<u32>>> {
        {
            let mut cache = self.unpacked.lock();
            if let Some(at) = cache.iter().position(|(i, _)| *i == index) {
                let entry = cache.remove(at);
                let pixels = entry.1.clone();
                cache.push(entry);
                return Ok(pixels);
            }
        }
        // Not under the lock, so that several threads can unpack at once.
        let pixels = Arc::new(unpack(packed, self.width)?);
        let mut cache = self.unpacked.lock();
        if cache.len() >= CACHED {
            cache.remove(0);
        }
        cache.push((index, pixels.clone()));
        Ok(pixels)
    }

    /// Frees the unpacked copies kept for reading.
    pub fn release_cache(&self) {
        *self.unpacked.lock() = Vec::new();
    }

    /// Bytes used for the pixels at the moment.
    pub fn memory(&self) -> usize {
        let strips = self.strips.iter().map(|s| match s {
            Strip::Raw(pixels) => pixels.capacity() * 4,
            Strip::Packed(packed) => packed.capacity(),
        });
        strips.sum::<usize>() + self.unpacked.lock().iter().map(|(_, p)| p.capacity() * 4).sum::<usize>()
    }
}

fn unpack(packed: &[u8], width: usize) -> Result<Vec<u32>> {
    let mut pixels = bitmap::reserve(STRIP_ROWS * width)?;
    pixels.resize(STRIP_ROWS * width, OPAQUE);
    decompress(packed, bitmap::as_bytes_mut(&mut pixels))?;
    Ok(pixels)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(range: std::ops::Range<usize>, width: usize) -> Vec<u32> {
        range.flat_map(|y| std::iter::repeat_n(y as u32, width)).collect()
    }

    #[test]
    fn keeps_every_row_through_packing_and_removing() {
        let width = 30;
        let mut strips = Strips::new(width);
        let mut height = 0;
        for (add, remove) in [(100, 0), (700, 50), (513, 600), (1000, 3), (1, 0), (300, 300)] {
            strips.append(&rows(height..height + add, width)).unwrap();
            height = height + add - remove;
            strips.remove_bottom(remove).unwrap();
            // More than the stitcher ever does: also strips that are changed again later.
            strips.settle(height);
            assert_eq!(strips.height(), height);
            let mut all = vec![0; height * width];
            strips.copy_rows(0, height, &mut all).unwrap();
            assert!(all == rows(0..height, width));
        }
        assert!(strips.strips.iter().filter(|s| matches!(s, Strip::Packed(_))).count() >= 5);
        assert!(strips.memory() < height * width * 4 / 2);
        let mut part = vec![0; 300 * width];
        for first in [1200, 0, 200, 700, 256, 1, height - 300] {
            strips.copy_rows(first, 300, &mut part).unwrap();
            assert!(part == rows(first..first + 300, width), "{first}");
        }
        assert!(strips.unpacked.lock().len() <= CACHED);
        strips.release_cache();
        assert!(strips.copy_rows(height - 299, 300, &mut part).is_err());
    }
}
