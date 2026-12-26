//! The monitors of the desktop, in physical pixels.

use windows::Win32::Foundation::{LPARAM, RECT};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::HiDpi::*;
use windows::core::BOOL;

use crate::geometry::PixelRect;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Monitor {
    pub bounds: PixelRect,
    /// 1.0 at 96 DPI.
    pub scale: f64,
    pub is_primary: bool,
}

/// The current thread works in physical pixels as long as the value lives.
pub(crate) struct PhysicalPixels(DPI_AWARENESS_CONTEXT);

impl PhysicalPixels {
    pub fn new() -> Self {
        // SAFETY: plain call; the old value is restored on drop, on the same thread because the type is not Send.
        Self(unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) })
    }
}

impl Drop for PhysicalPixels {
    fn drop(&mut self) {
        // SAFETY: as above.
        unsafe { SetThreadDpiAwarenessContext(self.0) };
    }
}

fn describe(handle: HMONITOR) -> Option<Monitor> {
    let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    let (mut x, mut y) = (96, 96);
    // SAFETY: the structure carries its size, and the outputs are valid.
    unsafe {
        GetMonitorInfoW(handle, &mut info).ok().ok()?;
        let _ = GetDpiForMonitor(handle, MDT_EFFECTIVE_DPI, &mut x, &mut y);
    }
    let RECT { left, top, right, bottom } = info.rcMonitor;
    Some(Monitor {
        bounds: PixelRect::new(left, top, right - left, bottom - top),
        scale: f64::from(x) / 96.0,
        // MONITORINFOF_PRIMARY
        is_primary: info.dwFlags & 1 != 0,
    })
}

/// All monitors, the primary one first.
pub fn monitors() -> Vec<Monitor> {
    extern "system" fn add(handle: HMONITOR, _: HDC, _: *mut RECT, list: LPARAM) -> BOOL {
        // SAFETY: `list` is the vector below, which outlives the enumeration.
        unsafe { &mut *(list.0 as *mut Vec<HMONITOR>) }.push(handle);
        true.into()
    }
    let _pixels = PhysicalPixels::new();
    let mut handles: Vec<HMONITOR> = Vec::new();
    // SAFETY: the callback only runs during the call.
    let _ = unsafe { EnumDisplayMonitors(None, None, Some(add), LPARAM(&raw mut handles as isize)) };
    let mut monitors: Vec<_> = handles.into_iter().filter_map(describe).collect();
    monitors.sort_by_key(|m| !m.is_primary);
    monitors
}

/// The monitor that shows the largest part of the area, or the nearest one.
pub fn monitor_of(area: PixelRect) -> Option<Monitor> {
    let _pixels = PhysicalPixels::new();
    let rect = RECT { left: area.x, top: area.y, right: area.right(), bottom: area.bottom() };
    // SAFETY: plain call.
    describe(unsafe { MonitorFromRect(&rect, MONITOR_DEFAULTTONEAREST) })
}
