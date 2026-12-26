//! Looks at a few lines of pixels to find out when a window has content. A window can be visible but still empty.
//! The pixels are only compared, and never saved or sent.

use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::WindowsAndMessaging::GetWindowRect;

/// Two columns of pixels: near the left side, where a main window has its navigation, and in the middle.
pub struct Columns(Vec<u32>);

/// Text gives many shades. An empty window has one, or a few with its frame and title.
const SHADES: usize = 24;

pub fn of_window(window: HWND) -> Option<Columns> {
    let mut rect = RECT::default();
    // SAFETY: the output is valid.
    unsafe { GetWindowRect(window, &mut rect) }.ok()?;
    read(rect)
}

pub fn read(rect: RECT) -> Option<Columns> {
    let (width, height) = (rect.right - rect.left, rect.bottom - rect.top);
    let mut pixels = vec![0u32; height.max(0) as usize * 2];
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: 2,
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            ..Default::default()
        },
        ..Default::default()
    };
    // SAFETY: the buffer has two columns of `height` pixels with four bytes, as the header says. Everything that is
    // created here is deleted here, after it was taken out of the device context.
    unsafe {
        let screen = GetDC(None);
        let memory = CreateCompatibleDC(Some(screen));
        let bitmap = CreateCompatibleBitmap(screen, 2, height);
        let before = SelectObject(memory, bitmap.into());
        let mut copied = true;
        for (to, share) in [(0, 8), (1, 50)] {
            let from = rect.left + width * share / 100;
            copied &= BitBlt(memory, to, 0, 1, height, Some(screen), from, rect.top, SRCCOPY).is_ok();
        }
        SelectObject(memory, before);
        let mut info = info;
        let lines =
            GetDIBits(memory, bitmap, 0, height as u32, Some(pixels.as_mut_ptr().cast()), &mut info, DIB_RGB_COLORS);
        let _ = DeleteObject(bitmap.into());
        let _ = DeleteDC(memory);
        ReleaseDC(None, screen);
        (copied && lines == height).then_some(Columns(pixels))
    }
}

impl Columns {
    pub fn has_content(&self) -> bool {
        let mut shades: Vec<u32> = self.0.iter().map(|p| p & 0x00FF_FFFF).collect();
        shades.sort_unstable();
        shades.dedup();
        shades.len() >= SHADES
    }

    /// Whether most of the pixels are different, for example darker.
    pub fn differs_from(&self, other: &Self) -> bool {
        let same = self.0.iter().zip(&other.0).filter(|(a, b)| a == b).count();
        self.0.len() != other.0.len() || same * 2 < self.0.len()
    }
}
