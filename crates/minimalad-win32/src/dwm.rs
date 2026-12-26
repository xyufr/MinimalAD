use minimalad_core::theme::ColorRgba;
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Dwm::{
    DWM_WINDOW_CORNER_PREFERENCE, DWMWA_CAPTION_COLOR, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS,
    DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE,
    DWMWCP_ROUND, DWMWCP_ROUNDSMALL, DwmGetWindowAttribute, DwmSetWindowAttribute,
};
use windows_core::BOOL;

const DWMSBT_DISABLE: u32 = 1;
const DWMSBT_MAINWINDOW_MICA: u32 = 2;

/// Applies Windows 11 native DWM styling: rounded corners, immersive dark mode,
/// caption tint, and optional Mica backdrop (falling back safely on unsupported builds).
pub fn apply_window_chrome(
    hwnd: HWND,
    is_dark: bool,
    caption_color: Option<ColorRgba>,
    use_mica: bool,
    small_corners: bool,
) {
    if hwnd.0.is_null() {
        return;
    }
    // SAFETY: All pointers match exact DWM attribute value sizes; errors on older OS builds are ignored.
    unsafe {
        let dark_val = BOOL(if is_dark { 1 } else { 0 });
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &dark_val as *const _ as *const std::ffi::c_void,
            std::mem::size_of::<BOOL>() as u32,
        );

        let corner: DWM_WINDOW_CORNER_PREFERENCE = if small_corners {
            DWMWCP_ROUNDSMALL
        } else {
            DWMWCP_ROUND
        };
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &corner as *const _ as *const std::ffi::c_void,
            std::mem::size_of::<DWM_WINDOW_CORNER_PREFERENCE>() as u32,
        );

        let cap = caption_color.map_or(0xFFFF_FFFFu32, |c| c.to_colorref());
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_CAPTION_COLOR,
            &cap as *const _ as *const std::ffi::c_void,
            std::mem::size_of::<u32>() as u32,
        );

        let backdrop = if use_mica {
            DWMSBT_MAINWINDOW_MICA
        } else {
            DWMSBT_DISABLE
        };
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_SYSTEMBACKDROP_TYPE,
            &backdrop as *const _ as *const std::ffi::c_void,
            std::mem::size_of::<u32>() as u32,
        );
    }
}

/// Returns the DWM extended frame bounds (without invisible drop-shadow borders).
pub fn get_extended_frame_bounds(hwnd: HWND) -> Option<RECT> {
    let mut rect = RECT::default();
    // SAFETY: RECT size matches DWMWA_EXTENDED_FRAME_BOUNDS.
    let res = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            &mut rect as *mut _ as *mut std::ffi::c_void,
            std::mem::size_of::<RECT>() as u32,
        )
    };
    res.ok().map(|_| rect)
}

/// Returns `true` if the window is cloaked by DWM (e.g., suspended UWP app on another desktop).
pub fn is_window_cloaked(hwnd: HWND) -> bool {
    let mut cloaked = 0u32;
    // SAFETY: u32 matches DWMWA_CLOAKED.
    let res = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            &mut cloaked as *mut _ as *mut std::ffi::c_void,
            std::mem::size_of::<u32>() as u32,
        )
    };
    res.is_ok() && cloaked != 0
}
