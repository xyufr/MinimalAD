//! Copies pictures and text to the clipboard. Building the data is separate, so that it can be tested alone.

use std::time::Duration;

use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND};
use windows::Win32::System::DataExchange::*;
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows::Win32::System::Ole::{CF_DIB, CF_UNICODETEXT};
use windows::core::w;

use crate::bitmap::{self, PixelRows};
use crate::encode::{Format, to_memory};
use crate::error::{CaptureError, Result};

const HEADER: usize = 40;

/// Bytes of the picture as a device independent bitmap.
pub fn dib_size(image: &dyn PixelRows) -> usize {
    HEADER + image.width() * image.height() * 4
}

/// Fills `target` with the `CF_DIB` form of a picture: a BITMAPINFOHEADER and 32-bit rows from bottom to top.
pub fn write_dib(image: &dyn PixelRows, target: &mut [u8]) -> Result<()> {
    let (width, height) = (image.width(), image.height());
    if target.len() != dib_size(image) {
        return Err(CaptureError::WrongSize);
    }
    let (header, pixels) = target.split_at_mut(HEADER);
    let fields = [HEADER as u32, width as u32, height as u32, 1 | 32 << 16, 0, (width * height * 4) as u32, 0, 0, 0, 0];
    for (out, value) in header.as_chunks_mut::<4>().0.iter_mut().zip(fields) {
        out.copy_from_slice(&value.to_le_bytes());
    }
    let block = (262_144 / width).clamp(1, 256).min(height);
    let mut rows = bitmap::allocate(width, block)?;
    let mut y = 0;
    while y < height {
        let count = block.min(height - y);
        let rows = &mut rows[..count * width];
        image.copy_rows(y, count, rows)?;
        for (i, row) in rows.chunks_exact(width).enumerate() {
            let start = (height - 1 - y - i) * width * 4;
            pixels[start..start + width * 4].copy_from_slice(bitmap::as_bytes(row));
        }
        y += count;
    }
    Ok(())
}

/// Null-terminated UTF-16, the `CF_UNICODETEXT` form.
pub fn text_data(text: &str) -> Vec<u8> {
    text.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect()
}

/// Memory that is handed over to the clipboard, or freed when that fails.
struct Global(HGLOBAL);

impl Global {
    fn new(size: usize, fill: impl FnOnce(&mut [u8]) -> Result<()>) -> Result<Self> {
        // SAFETY: the block is locked while it is filled, and has at least `size` bytes; zeroed before it is used.
        unsafe {
            let memory = Self(GlobalAlloc(GMEM_MOVEABLE, size).map_err(|_| CaptureError::OutOfMemory)?);
            let data = GlobalLock(memory.0).cast::<u8>();
            if data.is_null() {
                return Err(CaptureError::OutOfMemory);
            }
            data.write_bytes(0, size);
            let filled = fill(std::slice::from_raw_parts_mut(data, size));
            // Reports an error when the lock count reaches zero, which is the normal case.
            let _ = GlobalUnlock(memory.0);
            filled.map(|()| memory)
        }
    }

    fn copy(data: &[u8]) -> Result<Self> {
        Self::new(data.len(), |target| {
            target.copy_from_slice(data);
            Ok(())
        })
    }
}

impl Drop for Global {
    fn drop(&mut self) {
        // SAFETY: still owned by this value.
        let _ = unsafe { GlobalFree(Some(self.0)) };
    }
}

struct Open;

impl Open {
    fn new(owner: isize) -> Result<Self> {
        let mut tries = 10;
        loop {
            // SAFETY: the handle is only used by Windows, which checks it.
            match unsafe { OpenClipboard(Some(HWND(owner as *mut _))) } {
                Ok(()) => return Ok(Self),
                Err(e) if tries == 1 => return Err(e.into()),
                // Another program can hold the clipboard open for a moment.
                Err(_) => std::thread::sleep(Duration::from_millis(100)),
            }
            tries -= 1;
        }
    }

    fn set(&self, format: u32, memory: Global) -> Result<()> {
        // SAFETY: the clipboard is open, and owns the memory after success.
        unsafe { SetClipboardData(format, Some(HANDLE(memory.0.0)))? };
        std::mem::forget(memory);
        Ok(())
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        // SAFETY: opened by this value.
        let _ = unsafe { CloseClipboard() };
    }
}

fn put(owner: isize, formats: Vec<(u32, Global)>) -> Result<()> {
    let clipboard = Open::new(owner)?;
    // SAFETY: the clipboard is open.
    unsafe { EmptyClipboard()? };
    formats.into_iter().try_for_each(|(format, memory)| clipboard.set(format, memory))
}

/// Copies a picture as bitmap and as PNG. Windows offers the other bitmap formats by itself. `owner` is the window
/// (`HWND`) that copies. Waits up to a second while another program uses the clipboard.
pub fn copy_image(owner: isize, image: &dyn PixelRows) -> Result<()> {
    let dib = Global::new(dib_size(image), |target| write_dib(image, target))?;
    let png = Global::copy(&to_memory(image, Format::Png)?)?;
    // SAFETY: a constant name.
    let png_format = unsafe { RegisterClipboardFormatW(w!("PNG")) };
    let mut formats = vec![(CF_DIB.0 as u32, dib)];
    if png_format != 0 {
        formats.push((png_format, png));
    }
    put(owner, formats)
}

pub fn copy_text(owner: isize, text: &str) -> Result<()> {
    put(owner, vec![(CF_UNICODETEXT.0 as u32, Global::copy(&text_data(text))?)])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bitmap::Bitmap;

    #[test]
    fn dib_has_header_and_rows_from_the_bottom() {
        let pixels: Vec<u32> = (0..3 * 700).map(|i| 0xFF00_0000 | i).collect();
        let image = Bitmap::new(3, 700, pixels).unwrap();
        let mut dib = vec![0; dib_size(&image)];
        write_dib(&image, &mut dib).unwrap();
        let word = |at: usize| u32::from_le_bytes(dib[at..at + 4].try_into().unwrap());
        assert_eq!((word(0), word(4), word(8), word(12), word(16)), (40, 3, 700, 0x0020_0001, 0));
        for y in 0..700 {
            assert_eq!(word(HEADER + (699 - y) * 12), 0xFF00_0000 | (y * 3) as u32);
        }
        // Also a valid BMP file once it has a file header.
        let mut file = b"BM".to_vec();
        file.extend(((14 + dib.len()) as u32).to_le_bytes());
        file.extend([0; 4]);
        file.extend(54u32.to_le_bytes());
        file.extend(&dib);
        assert_eq!(crate::encode::tests::decode(&file).pixels(), image.pixels());
        assert!(write_dib(&image, &mut dib[1..]).is_err());
    }

    #[test]
    fn global_memory_holds_the_data() {
        let memory = Global::copy(&text_data("é中")).unwrap();
        // SAFETY: the block has six bytes.
        let data = unsafe { std::slice::from_raw_parts(GlobalLock(memory.0).cast::<u8>(), 6).to_vec() };
        assert_eq!(data, [0xE9, 0, 0x2D, 0x4E, 0, 0]);
        // SAFETY: locked above.
        let _ = unsafe { GlobalUnlock(memory.0) };
    }
}
