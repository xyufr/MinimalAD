//! Monitors, windows, pointer and the frozen picture of the desktop, all in physical pixels.

use std::marker::PhantomData;

use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT};
use windows::Win32::Graphics::Dwm::{
    DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DWMWINDOWATTRIBUTE, DwmGetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_WHEEL, MOUSEINPUT, SendInput,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::BOOL;

use crate::bitmap::Bitmap;
use crate::error::Result;
use crate::geometry::PixelRect;

/// Real pixels on every monitor for the current thread while this value lives. Without it Windows can scale the
/// coordinates of monitors with another DPI, and a screen copy would be cropped.
pub struct PhysicalPixels(DPI_AWARENESS_CONTEXT, PhantomData<*const ()>);

impl PhysicalPixels {
    pub fn enter() -> Self {
        // SAFETY: a predefined context, for this thread only.
        Self(unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) }, PhantomData)
    }
}

impl Drop for PhysicalPixels {
    fn drop(&mut self) {
        if !self.0.0.is_null() {
            // SAFETY: the context this thread had before; the type cannot move to another thread.
            unsafe { SetThreadDpiAwarenessContext(self.0) };
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MonitorArea {
    pub bounds: PixelRect,
    /// 1.0 at 96 DPI.
    pub scale: f64,
}

pub(crate) fn to_rect(r: RECT) -> PixelRect {
    PixelRect::new(r.left, r.top, r.right - r.left, r.bottom - r.top)
}

pub fn virtual_screen() -> PixelRect {
    let _pixels = PhysicalPixels::enter();
    // SAFETY: no pointers involved.
    let metric = |index| unsafe { GetSystemMetrics(index) };
    PixelRect::new(
        metric(SM_XVIRTUALSCREEN),
        metric(SM_YVIRTUALSCREEN),
        metric(SM_CXVIRTUALSCREEN),
        metric(SM_CYVIRTUALSCREEN),
    )
}

pub fn monitors() -> Vec<MonitorArea> {
    unsafe extern "system" fn add(monitor: HMONITOR, _: HDC, rect: *mut RECT, list: LPARAM) -> BOOL {
        let (mut dpi, mut dpi_y) = (0, 0);
        // SAFETY: Windows passes a valid rectangle, and `list` is the vector below, which outlives the enumeration.
        unsafe {
            let known = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut dpi_y).is_ok() && dpi > 0;
            let scale = if known { dpi as f64 / 96.0 } else { 1.0 };
            (*(list.0 as *mut Vec<MonitorArea>)).push(MonitorArea { bounds: to_rect(*rect), scale });
        }
        true.into()
    }
    let _pixels = PhysicalPixels::enter();
    let mut list: Vec<MonitorArea> = Vec::new();
    // SAFETY: the callback only runs during the call.
    let _ = unsafe { EnumDisplayMonitors(None, None, Some(add), LPARAM(&raw mut list as isize)) };
    list
}

/// Frozen picture of the whole desktop. Picture pixel (0, 0) is the top-left of `bounds`, and the monitors are given
/// relative to it.
#[derive(Clone, Debug)]
pub struct ScreenCapture {
    pub image: Bitmap,
    pub bounds: PixelRect,
    pub monitors: Vec<MonitorArea>,
}

impl ScreenCapture {
    pub fn take_desktop() -> Result<Self> {
        let _pixels = PhysicalPixels::enter();
        let bounds = virtual_screen();
        Ok(Self::new(crate::grab::capture(bounds)?, bounds, &monitors()))
    }

    /// `monitors` in screen coordinates.
    pub fn new(image: Bitmap, bounds: PixelRect, monitors: &[MonitorArea]) -> Self {
        let relative = |m: &MonitorArea| MonitorArea { bounds: m.bounds.offset(-bounds.x, -bounds.y), ..*m };
        Self { image, bounds, monitors: monitors.iter().map(relative).collect() }
    }

    /// The monitor at a picture position, or the first one.
    pub fn monitor_at(&self, x: f64, y: f64) -> MonitorArea {
        let all = &self.monitors;
        all.iter()
            .find(|m| m.bounds.contains(x, y))
            .or(all.first())
            .copied()
            .unwrap_or(MonitorArea { bounds: PixelRect::new(0, 0, self.bounds.width, self.bounds.height), scale: 1.0 })
    }

    pub fn max_scale(&self) -> f64 {
        self.monitors.iter().map(|m| m.scale).reduce(f64::max).unwrap_or(1.0)
    }

    pub fn to_screen(&self, r: PixelRect) -> PixelRect {
        r.offset(self.bounds.x, self.bounds.y)
    }

    pub fn from_screen(&self, r: PixelRect) -> PixelRect {
        r.offset(-self.bounds.x, -self.bounds.y)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WindowArea {
    /// `HWND` as a number.
    pub handle: isize,
    /// Visible frame without the shadow, in screen pixels.
    pub bounds: PixelRect,
}

fn dwm_attribute<T: Default>(window: HWND, attribute: DWMWINDOWATTRIBUTE) -> Option<T> {
    let mut value = T::default();
    // SAFETY: the size passed is that of the value.
    unsafe { DwmGetWindowAttribute(window, attribute, (&raw mut value).cast(), size_of::<T>() as u32) }.ok()?;
    Some(value)
}

/// Visible frame of a window. `None` when it is not drawn, or part of the desktop or the taskbar.
fn visible_bounds(window: HWND) -> Option<PixelRect> {
    // SAFETY: all of these accept any window handle, also one that was destroyed meanwhile.
    unsafe {
        if window.0.is_null() || !IsWindowVisible(window).as_bool() || IsIconic(window).as_bool() {
            return None;
        }
        let mut name = [0u16; 256];
        let length = GetClassNameW(window, &mut name).max(0) as usize;
        let name = String::from_utf16_lossy(&name[..length]);
        if matches!(name.as_str(), "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd") {
            return None;
        }
        // Suspended store apps and windows on another virtual desktop count as visible but are not drawn.
        if dwm_attribute::<u32>(window, DWMWA_CLOAKED).is_some_and(|cloaked| cloaked != 0) {
            return None;
        }
        let mut bounds = to_rect(dwm_attribute::<RECT>(window, DWMWA_EXTENDED_FRAME_BOUNDS)?);
        // The borders of a maximized window can reach into the neighbouring monitor.
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        if IsZoomed(window).as_bool()
            && GetMonitorInfoW(MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST), &mut info).as_bool()
        {
            bounds = bounds.intersect(to_rect(info.rcMonitor));
        }
        Some(bounds)
    }
}

/// Visible frame of the active window. `None` when there is none, for example while the desktop is active.
pub fn active_window_bounds() -> Option<PixelRect> {
    let _pixels = PhysicalPixels::enter();
    // SAFETY: no arguments.
    visible_bounds(unsafe { GetForegroundWindow() })
}

/// Visible top-level windows from front to back. Take it before showing an overlay, then look up the pointer position
/// with [`window_at`]. Windows that let clicks through are left out.
pub fn visible_windows() -> Vec<WindowArea> {
    unsafe extern "system" fn add(window: HWND, list: LPARAM) -> BOOL {
        // SAFETY: `list` is the vector below, which outlives the enumeration; the style query accepts any handle.
        unsafe {
            let transparent = GetWindowLongPtrW(window, GWL_EXSTYLE) as u32 & WS_EX_TRANSPARENT.0 != 0;
            if !transparent && let Some(bounds) = visible_bounds(window).filter(|b| !b.is_empty()) {
                (*(list.0 as *mut Vec<WindowArea>)).push(WindowArea { handle: window.0 as isize, bounds });
            }
        }
        true.into()
    }
    let _pixels = PhysicalPixels::enter();
    let mut list: Vec<WindowArea> = Vec::new();
    // SAFETY: the callback only runs during the call.
    let _ = unsafe { EnumWindows(Some(add), LPARAM(&raw mut list as isize)) };
    list
}

/// The frontmost window at a screen position.
pub fn window_at(windows: &[WindowArea], x: i32, y: i32) -> Option<WindowArea> {
    windows.iter().find(|w| w.bounds.contains(x as f64, y as f64)).copied()
}

/// True when the user works in a window of this program other than the given ones.
pub fn is_own_window_active(except: &[isize]) -> bool {
    let mut process = 0;
    // SAFETY: `process` receives the id; a null window gives 0.
    let window = unsafe {
        let window = GetForegroundWindow();
        GetWindowThreadProcessId(window, Some(&mut process));
        window
    };
    process == std::process::id() && !except.contains(&(window.0 as isize))
}

pub fn cursor() -> (i32, i32) {
    let _pixels = PhysicalPixels::enter();
    let mut point = POINT::default();
    // SAFETY: `point` is valid. On failure, such as on the secure desktop, it stays at the origin.
    let _ = unsafe { GetCursorPos(&mut point) };
    (point.x, point.y)
}

pub fn move_cursor(x: i32, y: i32) {
    let _pixels = PhysicalPixels::enter();
    // SAFETY: no pointers involved.
    let _ = unsafe { SetCursorPos(x, y) };
}

/// Some programs only scroll while they are active.
pub fn activate_window_at(x: i32, y: i32) {
    let _pixels = PhysicalPixels::enter();
    // SAFETY: null results are checked, and stale handles are harmless.
    unsafe {
        let window = WindowFromPoint(POINT { x, y });
        if !window.0.is_null() {
            let _ = SetForegroundWindow(GetAncestor(window, GA_ROOT));
        }
    }
}

/// Turns the mouse wheel at the pointer position; negative scrolls down. 120 is one notch.
pub fn turn_wheel(delta: i32) {
    let mouse = MOUSEINPUT { mouseData: delta as u32, dwFlags: MOUSEEVENTF_WHEEL, ..Default::default() };
    let input = INPUT { r#type: INPUT_MOUSE, Anonymous: INPUT_0 { mi: mouse } };
    // SAFETY: one initialized structure of the given size.
    unsafe { SendInput(&[input], size_of::<INPUT>() as i32) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_works_in_picture_coordinates() {
        let monitor = |x, scale| MonitorArea { bounds: PixelRect::new(x, 0, 4, 4), scale };
        let image = Bitmap::new(8, 4, vec![0; 32]).unwrap();
        let bounds = PixelRect::new(-4, 0, 8, 4);
        let capture = ScreenCapture::new(image, bounds, &[monitor(0, 1.0), monitor(-4, 1.5)]);
        assert_eq!(capture.monitor_at(1.0, 1.0), MonitorArea { bounds: PixelRect::new(0, 0, 4, 4), scale: 1.5 });
        assert_eq!(capture.monitor_at(5.0, 1.0).scale, 1.0);
        assert_eq!(capture.monitor_at(50.0, 1.0).scale, 1.0);
        assert_eq!(capture.max_scale(), 1.5);
        let r = PixelRect::new(1, 1, 2, 2);
        assert_eq!(capture.to_screen(r).x, -3);
        assert_eq!(capture.from_screen(capture.to_screen(r)), r);
    }

    #[test]
    fn frontmost_window_wins() {
        let window = |handle, x| WindowArea { handle, bounds: PixelRect::new(x, 0, 10, 10) };
        let list = [window(1, 5), window(2, 0)];
        assert_eq!(window_at(&list, 7, 5).unwrap().handle, 1);
        assert_eq!(window_at(&list, 2, 5).unwrap().handle, 2);
        assert_eq!(window_at(&list, 40, 5), None);
    }

    #[test]
    fn monitors_lie_inside_the_virtual_screen() {
        let all = virtual_screen();
        for monitor in monitors() {
            assert_eq!(monitor.bounds.intersect(all), monitor.bounds);
            assert!(monitor.scale >= 1.0);
        }
        // Only checks that these run; the result depends on what is open.
        let _ = (active_window_bounds(), visible_windows(), cursor(), is_own_window_active(&[]));
    }
}
