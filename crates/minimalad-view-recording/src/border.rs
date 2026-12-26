//! The red line around the recorded area: four thin windows, which need no graphics device while the recording runs.

use minimalad_recording::PixelRect;
use minimalad_toolkit::Color;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, Result, w};

use crate::area;

pub struct Border(Vec<HWND>);

fn color_ref(color: Color) -> COLORREF {
    let [_, r, g, b] = color.channels();
    COLORREF(u32::from_le_bytes([r, g, b, 0]))
}

impl Border {
    pub fn show(around: &PixelRect, scale: f64, color: Color, capturable: bool) -> Result<Self> {
        const NAME: PCWSTR = w!("MinimalAD.RecordingBorder");
        let mut border = Self(Vec::with_capacity(4));
        for r in area::outline(around, area::line_width(scale)) {
            // SAFETY: the class has a static name; registering it again fails without harm. The mouse goes through a
            // window that is both layered and transparent.
            unsafe {
                let instance = GetModuleHandleW(None)?.into();
                let class = WNDCLASSW {
                    lpfnWndProc: Some(procedure),
                    hInstance: instance,
                    lpszClassName: NAME,
                    ..Default::default()
                };
                RegisterClassW(&class);
                let hwnd = CreateWindowExW(
                    WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED | WS_EX_TRANSPARENT,
                    NAME,
                    PCWSTR::null(),
                    WS_POPUP,
                    r.x,
                    r.y,
                    r.width,
                    r.height,
                    None,
                    None,
                    Some(instance),
                    None,
                )?;
                border.0.push(hwnd);
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, color_ref(color).0 as isize);
                SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA)?;
                if !capturable {
                    let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
                }
                let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            }
        }
        Ok(border)
    }

    pub fn recolor(&self, color: Color) {
        for hwnd in &self.0 {
            // SAFETY: the windows exist as long as `self`.
            unsafe {
                SetWindowLongPtrW(*hwnd, GWLP_USERDATA, color_ref(color).0 as isize);
                let _ = InvalidateRect(Some(*hwnd), None, true);
            }
        }
    }
}

impl Drop for Border {
    fn drop(&mut self) {
        for hwnd in &self.0 {
            // SAFETY: the window was created on this thread and is destroyed once.
            let _ = unsafe { DestroyWindow(*hwnd) };
        }
    }
}

unsafe extern "system" fn procedure(hwnd: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // SAFETY: draws into the device context of this message, and frees the brush.
    unsafe {
        match message {
            WM_ERASEBKGND => {
                let mut r = RECT::default();
                let _ = GetClientRect(hwnd, &mut r);
                let brush = CreateSolidBrush(COLORREF(GetWindowLongPtrW(hwnd, GWLP_USERDATA) as u32));
                FillRect(HDC(wparam.0 as _), &r, brush);
                let _ = DeleteObject(brush.into());
                LRESULT(1)
            }
            // The size is exact on every monitor.
            WM_DPICHANGED => LRESULT(0),
            _ => DefWindowProcW(hwnd, message, wparam, lparam),
        }
    }
}
