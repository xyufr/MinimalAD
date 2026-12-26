//! Where the mouse pointer is and what it looks like.

use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::WindowsAndMessaging::*;

/// GDI memory with 32-bit BGR rows from top to bottom. Used on one thread.
pub(crate) struct Surface {
    dc: HDC,
    bitmap: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u8,
    bytes: usize,
}

impl Surface {
    pub fn new(width: i32, height: i32) -> windows::core::Result<Self> {
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                // Top-down.
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            },
            ..Default::default()
        };
        // SAFETY: everything created here is owned by the value or released before an early return.
        unsafe {
            let dc = CreateCompatibleDC(None);
            if dc.is_invalid() {
                return Err(windows::core::Error::from_thread());
            }
            let mut bits = std::ptr::null_mut();
            match CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0) {
                Ok(bitmap) if !bits.is_null() => {
                    let old = SelectObject(dc, bitmap.into());
                    Ok(Self { dc, bitmap, old, bits: bits.cast(), bytes: width as usize * height as usize * 4 })
                }
                result => {
                    let _ = DeleteDC(dc);
                    Err(result.err().unwrap_or_else(|| windows::Win32::Foundation::E_OUTOFMEMORY.into()))
                }
            }
        }
    }

    pub fn dc(&self) -> HDC {
        self.dc
    }

    pub fn pixels(&mut self) -> &mut [u8] {
        // SAFETY: the bitmap has this many bytes and lives as long as the value. GDI is flushed, so it does not draw any more.
        unsafe {
            let _ = GdiFlush();
            std::slice::from_raw_parts_mut(self.bits, self.bytes)
        }
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        // SAFETY: all three belong to this value and are released once.
        unsafe {
            SelectObject(self.dc, self.old);
            let _ = DeleteObject(self.bitmap.into());
            let _ = DeleteDC(self.dc);
        }
    }
}

/// The pointer drawn on black and, below, the same on white. Together they describe every kind of pointer, also the
/// ones that invert what is behind them.
pub(crate) struct CursorPicture {
    /// Another picture has another key.
    pub key: u64,
    pub width: i32,
    pub height: i32,
    pub pixels: Vec<u8>,
    hotspot: (i32, i32),
}

#[derive(Default)]
pub(crate) struct Cursor {
    handle: usize,
    age: u32,
    picture: Option<CursorPicture>,
}

/// Pictures after which the same pointer is read again: a program can destroy its pointer, and Windows then reuses the handle.
const MAX_AGE: u32 = 60;

impl Cursor {
    /// Position of the hot spot on the screen; `None` while the pointer is hidden. The thread has to work in physical pixels.
    pub fn position(&mut self) -> Option<(i32, i32)> {
        let mut info = CURSORINFO { cbSize: size_of::<CURSORINFO>() as u32, ..Default::default() };
        // SAFETY: the structure carries its size.
        let visible = unsafe { GetCursorInfo(&mut info) }.is_ok() && info.flags == CURSOR_SHOWING;
        if !visible {
            return None;
        }
        self.age += 1;
        let handle = info.hCursor.0 as usize;
        if handle != self.handle || self.age >= MAX_AGE {
            self.handle = handle;
            self.age = 0;
            self.picture = read_picture(HICON(info.hCursor.0));
        }
        Some((info.ptScreenPos.x, info.ptScreenPos.y))
    }

    /// The picture of the pointer and where its corner belongs for this position.
    pub fn picture(&self, position: (i32, i32)) -> Option<(&CursorPicture, (i32, i32))> {
        let picture = self.picture.as_ref()?;
        Some((picture, (position.0 - picture.hotspot.0, position.1 - picture.hotspot.1)))
    }
}

fn read_picture(icon: HICON) -> Option<CursorPicture> {
    let mut info = ICONINFO::default();
    let mut bitmap = BITMAP::default();
    // SAFETY: the outputs are valid, and both bitmaps are ours to delete.
    let (read, has_color) = unsafe {
        GetIconInfo(icon, &mut info).ok()?;
        let has_color = !info.hbmColor.is_invalid();
        let source = if has_color { info.hbmColor } else { info.hbmMask };
        let read = GetObjectW(source.into(), size_of::<BITMAP>() as i32, Some((&raw mut bitmap).cast()));
        for part in [info.hbmMask, info.hbmColor] {
            if !part.is_invalid() {
                let _ = DeleteObject(part.into());
            }
        }
        (read, has_color)
    };
    // Without colors, the mask holds two pictures below each other.
    let (width, height) = (bitmap.bmWidth, if has_color { bitmap.bmHeight } else { bitmap.bmHeight / 2 });
    if read == 0 || !(1..=1024).contains(&width) || !(1..=1024).contains(&height) {
        return None;
    }
    let mut surface = Surface::new(width, height * 2).ok()?;
    let half = width as usize * height as usize * 4;
    surface.pixels()[half..].fill(0xFF);
    for y in [0, height] {
        // SAFETY: the surface is valid; a destroyed icon only makes the call fail.
        unsafe { DrawIconEx(surface.dc(), 0, y, icon, 0, 0, 0, None, DI_NORMAL).ok()? };
    }
    let pixels = surface.pixels().to_vec();
    Some(CursorPicture {
        key: hash(&pixels),
        width,
        height,
        pixels,
        hotspot: (info.xHotspot as i32, info.yHotspot as i32),
    })
}

fn hash(bytes: &[u8]) -> u64 {
    use std::hash::{DefaultHasher, Hasher};
    let mut hasher = DefaultHasher::new();
    hasher.write(bytes);
    hasher.finish()
}

#[cfg(test)]
pub(crate) fn arrow() -> Option<CursorPicture> {
    // SAFETY: loads a shared pointer that is never destroyed.
    read_picture(HICON(unsafe { LoadCursorW(None, IDC_ARROW) }.ok()?.0))
}

#[cfg(test)]
pub(crate) fn text_pointer() -> Option<CursorPicture> {
    // SAFETY: as above.
    read_picture(HICON(unsafe { LoadCursorW(None, IDC_IBEAM) }.ok()?.0))
}
