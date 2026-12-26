//! Safe, centralized Win32 native wrappers for MinimalAD Rust Native.
//! Every `unsafe` FFI call is encapsulated here with documented preconditions and RAII lifetimes.

pub mod dwm;
pub mod hotkey;
pub mod process;
pub mod registry;
pub mod tray;

use windows::Win32::Foundation::HWND;
use windows::Win32::Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::Win32::UI::Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForWindow, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::{
    SPI_GETCLIENTAREAANIMATION, SPI_GETHIGHCONTRAST, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
    SystemParametersInfoW,
};
use windows_core::BOOL;

/// Encodes a Rust `&str` into a NUL-terminated UTF-16 `Vec<u16>`.
pub fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Decodes a NUL-terminated UTF-16 slice into a `String`.
pub fn from_wide(slice: &[u16]) -> String {
    let len = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
    String::from_utf16_lossy(&slice[..len])
}

/// Enables Per-Monitor DPI Awareness V2 for crisp rendering across 100%-200%+ displays.
pub fn enable_per_monitor_dpi_v2() {
    // SAFETY: Process-global DPI awareness call; harmless if already declared via manifest.
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}

/// Returns the DPI for `hwnd`, falling back to 96.
pub fn get_window_dpi(hwnd: HWND) -> u32 {
    if hwnd.0.is_null() {
        return 96;
    }
    // SAFETY: GetDpiForWindow returns 0 on invalid HWND.
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    if dpi == 0 { 96 } else { dpi }
}

/// Returns DPI scale factor (e.g., 1.0 at 96 DPI, 1.25 at 120 DPI, 1.5 at 144 DPI).
pub fn get_window_scale(hwnd: HWND) -> f32 {
    get_window_dpi(hwnd) as f32 / 96.0
}

/// Returns `true` if the current process is running elevated (Administrator).
pub fn is_elevated() -> bool {
    // SAFETY: Standard Win32 token query with checked handle cleanup.
    unsafe {
        let mut token = windows::Win32::Foundation::HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let mut elevation = TOKEN_ELEVATION::default();
        let mut out_len = 0u32;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            Some(&mut elevation as *mut _ as *mut std::ffi::c_void),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut out_len,
        )
        .is_ok();
        let _ = windows::Win32::Foundation::CloseHandle(token);
        ok && elevation.TokenIsElevated != 0
    }
}

/// Returns `true` if Windows High Contrast mode is active.
pub fn is_high_contrast() -> bool {
    // SAFETY: HighContrast struct is properly initialized with cbSize.
    unsafe {
        let mut hc = HIGHCONTRASTW {
            cbSize: std::mem::size_of::<HIGHCONTRASTW>() as u32,
            ..Default::default()
        };
        if SystemParametersInfoW(
            SPI_GETHIGHCONTRAST,
            hc.cbSize,
            Some(&mut hc as *mut _ as *mut std::ffi::c_void),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
        .is_ok()
        {
            (hc.dwFlags & HCF_HIGHCONTRASTON) != Default::default()
        } else {
            false
        }
    }
}

/// Returns `true` if Windows "Show animations in Windows" is disabled (reduced motion).
pub fn is_reduced_motion() -> bool {
    // SAFETY: BOOL pointer passed to SPI_GETCLIENTAREAANIMATION.
    unsafe {
        let mut animations_enabled = BOOL(1);
        if SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some(&mut animations_enabled as *mut _ as *mut std::ffi::c_void),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
        .is_ok()
        {
            !animations_enabled.as_bool()
        } else {
            false
        }
    }
}
