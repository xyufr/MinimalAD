//! Copies the screen with GDI, and with Desktop Duplication where GDI has the wrong colours.

use windows::Win32::Graphics::Gdi::*;

use crate::bitmap::{self, Bitmap, OPAQUE};
use crate::error::{CaptureError, Result};
use crate::geometry::PixelRect;
use crate::screen::PhysicalPixels;

/// Captures a part of the screen, given in physical pixels.
///
/// GDI is the normal way: for a single picture it is several times faster than Desktop Duplication, which has to
/// start a Direct3D device first. A monitor in HDR mode is the exception, because GDI clips its bright colours.
pub fn capture(bounds: PixelRect) -> Result<Bitmap> {
    if crate::duplication::has_hdr(bounds)
        && let Ok(image) = crate::duplication::capture(bounds)
    {
        return Ok(image);
    }
    ScreenGrabber::default().grab(bounds)
}

/// Captures with GDI and keeps its buffer, for taking many pictures of one size.
#[derive(Default)]
pub struct ScreenGrabber(Option<Section>);

struct Section {
    dc: HDC,
    bitmap: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u32,
    width: i32,
    height: i32,
}

/// The device context of the whole screen.
struct ScreenDc(HDC);

impl ScreenDc {
    fn get() -> Result<Self> {
        // SAFETY: null stands for the whole screen; released on drop.
        let dc = unsafe { GetDC(None) };
        if dc.is_invalid() { Err(windows::core::Error::from_thread().into()) } else { Ok(Self(dc)) }
    }
}

impl Drop for ScreenDc {
    fn drop(&mut self) {
        // SAFETY: obtained with `GetDC(None)` on this thread.
        unsafe { ReleaseDC(None, self.0) };
    }
}

impl Section {
    fn new(screen: &ScreenDc, width: i32, height: i32) -> Result<Self> {
        bitmap::checked_size(width.max(0) as usize, height.max(0) as usize)?;
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height, // Rows from top to bottom.
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        // SAFETY: every object is checked, and released on failure or by `drop`.
        unsafe {
            let dc = CreateCompatibleDC(Some(screen.0));
            if dc.is_invalid() {
                return Err(windows::core::Error::from_thread().into());
            }
            let mut bits = std::ptr::null_mut();
            let bitmap = match CreateDIBSection(Some(screen.0), &info, DIB_RGB_COLORS, &mut bits, None, 0) {
                Ok(bitmap) if !bits.is_null() => bitmap,
                failed => {
                    let _ = DeleteDC(dc);
                    return Err(failed.err().map_or(CaptureError::OutOfMemory, CaptureError::Windows));
                }
            };
            let old = SelectObject(dc, bitmap.into());
            Ok(Self { dc, bitmap, old, bits: bits.cast(), width, height })
        }
    }
}

impl Drop for Section {
    fn drop(&mut self) {
        // SAFETY: the bitmap must leave the context before both are deleted, each exactly once.
        unsafe {
            SelectObject(self.dc, self.old);
            let _ = DeleteObject(self.bitmap.into());
            let _ = DeleteDC(self.dc);
        }
    }
}

impl ScreenGrabber {
    pub fn grab(&mut self, bounds: PixelRect) -> Result<Bitmap> {
        let mut pixels = Vec::new();
        self.grab_into(bounds, &mut pixels)?;
        Bitmap::new(bounds.width as usize, bounds.height as usize, pixels)
    }

    /// Like `grab`, but reuses a buffer.
    pub fn grab_into(&mut self, bounds: PixelRect, pixels: &mut Vec<u32>) -> Result<()> {
        let _pixels = PhysicalPixels::enter();
        let screen = ScreenDc::get()?;
        if self.0.as_ref().is_none_or(|s| (s.width, s.height) != (bounds.width, bounds.height)) {
            self.0 = None;
            self.0 = Some(Section::new(&screen, bounds.width, bounds.height)?);
        }
        let Some(section) = &self.0 else { return Err(CaptureError::OutOfMemory) };
        let count = bounds.width as usize * bounds.height as usize;
        pixels.clear();
        pixels.try_reserve_exact(count).map_err(|_| CaptureError::OutOfMemory)?;
        // SAFETY: the section holds width x height pixels, and GdiFlush completes the copy before they are read.
        let source = unsafe {
            BitBlt(section.dc, 0, 0, bounds.width, bounds.height, Some(screen.0), bounds.x, bounds.y, SRCCOPY)?;
            let _ = GdiFlush();
            std::slice::from_raw_parts(section.bits, count)
        };
        pixels.extend(source.iter().map(|p| p | OPAQUE));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grabs_any_size_and_refuses_nonsense() {
        // Nothing is asserted about the content, and a locked desktop is no failure of the code.
        let mut grabber = ScreenGrabber::default();
        for (width, height) in [(64, 32), (64, 32), (33, 7)] {
            match grabber.grab(PixelRect::new(0, 0, width, height)) {
                Ok(image) => {
                    assert_eq!((image.width(), image.height()), (width as usize, height as usize));
                    assert!(image.pixels().iter().all(|p| p & OPAQUE == OPAQUE));
                }
                Err(e) => assert!(matches!(e, CaptureError::Windows(_)), "{e}"),
            }
        }
        assert!(grabber.grab(PixelRect::new(0, 0, 0, 5)).is_err());
        assert!(grabber.grab(PixelRect::new(0, 0, -3, 5)).is_err());
        assert!(matches!(grabber.grab(PixelRect::new(0, 0, 60_000, 60_000)), Err(CaptureError::TooLarge)));
    }
}
