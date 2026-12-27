//! Finds the taskbars of Explorer and the place for a strip on them. Reads only.
//!
//! The strip lies above the taskbar as a window of its own. It must never become a child of the taskbar, or be owned by
//! it, as in the C# version: Windows then joins the input of both programs, and whenever this one is busy, the
//! taskbar, the desktop and the keyboard stop, too.

use minimalad_toolkit::Waker;
use minimalad_win32::registry::{Hive, Key};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HWND, LPARAM, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_DISABLE_OLE1DDE, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
    CoUninitialize,
};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Accessibility::{
    CUIAutomation, HWINEVENTHOOK, IUIAutomation, SetWinEventHook, TreeScope_Descendants, UIA_AutomationIdPropertyId,
    UnhookWinEvent, WINEVENTPROC,
};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BSTR, PCWSTR, w};

const PERSONALIZE: &str = r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize";
const EXPLORER: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced";

fn find(parent: Option<HWND>, after: Option<HWND>, class: PCWSTR) -> Option<HWND> {
    // SAFETY: the class name is null-terminated.
    unsafe { FindWindowExW(parent, after, class, PCWSTR::null()) }.ok().filter(|h| !h.is_invalid())
}

pub fn primary() -> Option<HWND> {
    find(None, None, w!("Shell_TrayWnd"))
}

/// The taskbars on the other monitors.
pub fn secondary() -> Vec<HWND> {
    let mut found = Vec::new();
    while let Some(next) = find(None, found.last().copied(), w!("Shell_SecondaryTrayWnd")) {
        if found.contains(&next) || found.len() == 32 {
            break;
        }
        found.push(next);
    }
    found
}

/// The area with the icons and the clock.
pub fn notification_area(bar: HWND) -> Option<RECT> {
    bounds(find(Some(bar), None, w!("TrayNotifyWnd"))?)
}

pub fn bounds(hwnd: HWND) -> Option<RECT> {
    let mut r = RECT::default();
    // SAFETY: `r` is a valid output.
    unsafe { GetWindowRect(hwnd, &mut r) }.ok()?;
    (r.right > r.left && r.bottom > r.top).then_some(r)
}

pub fn dpi(hwnd: HWND) -> u32 {
    // SAFETY: returns 0 for a window that is gone.
    unsafe { GetDpiForWindow(hwnd) }.max(96)
}

pub fn is_light() -> bool {
    Key::open(Hive::CurrentUser, PERSONALIZE).and_then(|k| k.dword("SystemUsesLightTheme")).unwrap_or(1) != 0
}

/// With icons on the left, Windows 11 puts the weather next to the tray, where the strip wants to be.
pub fn widgets_are_on_the_right() -> bool {
    Key::open(Hive::CurrentUser, EXPLORER)
        .is_some_and(|k| k.dword("TaskbarAl") == Some(0) && k.dword("TaskbarDa").unwrap_or(1) != 0)
}

/// What the place of a strip depends on, in pixels of the screen.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Geometry {
    pub bar: RECT,
    pub notification_area: Option<RECT>,
    /// Left edge of the weather button.
    pub obstacle: Option<i32>,
    /// The weather button is there, but nobody has measured it yet.
    pub reserve: bool,
    pub primary: bool,
    pub scale: f32,
    /// Of the strip, in units.
    pub width: f32,
}

impl Geometry {
    pub fn strip(&self) -> RECT {
        let px = |units: f32| (units * self.scale).round() as i32;
        let bar = &self.bar;
        let bar_height = (bar.bottom - bar.top).max(px(36.0));
        let height = (bar_height - px(6.0)).clamp(px(26.0), px(28.0).max(bar_height - 2));
        let gap = px(10.0);
        let mut right = match self.notification_area {
            Some(area) if self.primary => area.left - gap,
            None if self.primary => bar.right - gap,
            // The clock of a secondary taskbar is not a window of its own.
            _ => bar.right - px(100.0),
        };
        if self.primary {
            let middle = (bar.left + bar.right) / 2;
            match self.obstacle {
                Some(left) if left > middle && left < right + gap => right = right.min(left - gap),
                None if self.reserve => right -= px(168.0),
                _ => {}
            }
        }
        let width = px(self.width);
        let left = (right - width).max(bar.left + px(8.0));
        let top = bar.top + ((bar.bottom - bar.top - height) / 2).max(0);
        RECT { left, top, right: left + width, bottom: top + height }
    }
}

/// Keeps a window the user dragged on some screen, also after a monitor was unplugged.
pub fn keep_on_screen(x: i32, y: i32, width: i32, height: i32) -> (i32, i32) {
    // SAFETY: reads system values.
    let [left, top, w, h] = unsafe {
        [SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN].map(|m| GetSystemMetrics(m))
    };
    (x.clamp(left, (left + w - width).max(left)), y.clamp(top, (top + h - height).max(top)))
}

/// Moves a strip to `r` on the screen. Tells the window about the scale of its taskbar first, so that it is drawn once.
pub fn place(hwnd: HWND, r: RECT, dpi: u32, dpi_changed: bool) {
    // SAFETY: all pointers refer to locals; the message goes to an own window of this thread.
    unsafe {
        if dpi_changed {
            let both = WPARAM((dpi | dpi << 16) as usize);
            SendMessageW(hwnd, WM_DPICHANGED, Some(both), Some(LPARAM(&raw const r as isize)));
        }
        let (w, h) = (r.right - r.left, r.bottom - r.top);
        let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), r.left, r.top, w, h, SWP_NOACTIVATE);
    }
}

/// Puts the strip above its taskbar again. Windows brings the taskbar to the front when it is clicked.
pub fn keep_above(hwnd: HWND, bar: HWND) {
    // SAFETY: plain queries, and a change of an own window.
    unsafe {
        let mut above = GetWindow(hwnd, GW_HWNDPREV);
        // Only few windows are above others that stay on top. The limit is for a list that changes meanwhile.
        for _ in 0..1000 {
            let Ok(window) = above else { return };
            if window == bar {
                let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
                let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, flags);
                return;
            }
            above = GetWindow(window, GW_HWNDPREV);
        }
    }
}

/// Whether the taskbar is hidden, or has slid out of the screen because it hides automatically.
pub fn is_away(bar: HWND) -> bool {
    let Some(r) = bounds(bar) else { return true };
    // SAFETY: plain queries with a valid output.
    let screen = unsafe {
        if !IsWindowVisible(bar).as_bool() {
            return true;
        }
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        if !GetMonitorInfoW(MonitorFromWindow(bar, MONITOR_DEFAULTTONEAREST), &mut info).as_bool() {
            return false;
        }
        info.rcMonitor
    };
    is_mostly_outside(r, screen)
}

fn is_mostly_outside(r: RECT, screen: RECT) -> bool {
    let w = i64::from((r.right.min(screen.right) - r.left.max(screen.left)).max(0));
    let h = i64::from((r.bottom.min(screen.bottom) - r.top.max(screen.top)).max(0));
    w * h * 2 < i64::from(r.right - r.left) * i64::from(r.bottom - r.top)
}

/// Tells when another window comes to the front, or a taskbar moves, appears or disappears. The events arrive in the
/// message queue of this thread; Explorer does not wait for them.
pub struct Follower {
    hooks: Vec<HWINEVENTHOOK>,
    /// The taskbar whose thread is watched.
    pub bar: Option<HWND>,
}

impl Follower {
    pub fn new(bar: Option<HWND>, event: WINEVENTPROC) -> Self {
        // SAFETY: the callback is a function, and hooks of this kind load nothing into other programs.
        let hook = |first, last, process, thread| unsafe {
            let flags = WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS;
            SetWinEventHook(first, last, None, event, process, thread, flags)
        };
        let mut hooks = vec![hook(EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND, 0, 0)];
        if let Some(bar) = bar {
            let mut process = 0;
            // SAFETY: a valid output. A window that is gone gives 0.
            let thread = unsafe { GetWindowThreadProcessId(bar, Some(&mut process)) };
            if thread != 0 {
                hooks.push(hook(EVENT_OBJECT_SHOW, EVENT_OBJECT_HIDE, process, thread));
                hooks.push(hook(EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_LOCATIONCHANGE, process, thread));
            }
        }
        hooks.retain(|h| !h.is_invalid());
        Self { hooks, bar }
    }
}

impl Drop for Follower {
    fn drop(&mut self) {
        for hook in &self.hooks {
            // SAFETY: set by this thread and removed once.
            let _ = unsafe { UnhookWinEvent(*hook) };
        }
    }
}

/// Whether a full-screen program covers the monitor of `hwnd`.
pub fn is_covered(hwnd: HWND) -> bool {
    // SAFETY: plain queries with valid outputs.
    unsafe {
        let front = GetForegroundWindow();
        if front.is_invalid() || front == hwnd {
            return false;
        }
        let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        if MonitorFromWindow(front, MONITOR_DEFAULTTONEAREST) != monitor {
            return false;
        }
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(monitor, &mut info);
        let (Some(r), all) = (bounds(front), info.rcMonitor) else { return false };
        if r.left > all.left || r.top > all.top || r.right < all.right || r.bottom < all.bottom {
            return false;
        }
        // The desktop is a window of this size too.
        let mut class = [0; 32];
        let n = GetClassNameW(front, &mut class) as usize;
        let class = String::from_utf16_lossy(&class[..n]);
        let maximized = IsZoomed(front).as_bool() && GetWindowLongPtrW(front, GWL_STYLE) & WS_CAPTION.0 as isize != 0;
        !matches!(&*class, "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd") && !maximized
    }
}

/// How often the weather button is measured. Its text, and with it the width, changes.
const PROBE_INTERVAL: Duration = Duration::from_secs(60);

#[derive(Default)]
struct Found {
    /// `Some(None)`: looked, and there is nothing.
    obstacle: Option<Option<i32>>,
    running: bool,
}

/// Asks UI Automation where the weather button is. That talks to Explorer, so it happens on another thread, and only
/// with left-aligned icons.
#[derive(Default)]
pub struct ObstacleProbe {
    found: Arc<Mutex<Found>>,
    last: Option<Instant>,
}

impl ObstacleProbe {
    pub fn forget(&mut self) {
        *self = Self::default();
    }

    /// The outer `None` means that it is not known yet.
    pub fn result(&self) -> Option<Option<i32>> {
        self.found.lock().unwrap_or_else(|e| e.into_inner()).obstacle
    }

    pub fn refresh(&mut self, bar: HWND, waker: &Waker) {
        if self.last.is_some_and(|l| l.elapsed() < PROBE_INTERVAL) {
            return;
        }
        let mut found = self.found.lock().unwrap_or_else(|e| e.into_inner());
        if found.running {
            return;
        }
        self.last = Some(Instant::now());
        let (shared, waker, bar) = (self.found.clone(), waker.clone(), bar.0 as isize);
        let started = std::thread::Builder::new().name("taskbar probe".into()).spawn(move || {
            let obstacle = right_obstacle(HWND(bar as _));
            let mut found = shared.lock().unwrap_or_else(|e| e.into_inner());
            let changed = found.obstacle != Some(obstacle);
            *found = Found { obstacle: Some(obstacle), running: false };
            drop(found);
            if changed {
                waker.wake();
            }
        });
        found.running = started.is_ok();
    }
}

fn right_obstacle(bar: HWND) -> Option<i32> {
    let r = bounds(bar)?;
    // SAFETY: plain COM calls; every object is dropped before CoUninitialize.
    unsafe {
        if CoInitializeEx(None, COINIT_MULTITHREADED | COINIT_DISABLE_OLE1DDE).is_err() {
            return None;
        }
        let search = || -> windows::core::Result<Option<i32>> {
            let automation: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)?;
            let root = automation.ElementFromHandle(bar)?;
            let mut leftmost = None;
            for id in ["WidgetsButton", "CopilotButton"] {
                let id = VARIANT::from(BSTR::from(id));
                let condition = automation.CreatePropertyCondition(UIA_AutomationIdPropertyId, &id)?;
                let Ok(button) = root.FindFirst(TreeScope_Descendants, &condition) else { continue };
                let b = button.CurrentBoundingRectangle()?;
                if b.right - b.left > 4 && b.left > (r.left + r.right) / 2 && b.right <= r.right {
                    leftmost = Some(leftmost.map_or(b.left, |l: i32| l.min(b.left)));
                }
            }
            Ok(leftmost)
        };
        let found = search().ok().flatten();
        CoUninitialize();
        found
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn geometry() -> Geometry {
        Geometry {
            bar: RECT { left: 0, top: 1032, right: 1920, bottom: 1080 },
            notification_area: Some(RECT { left: 1700, top: 1032, right: 1920, bottom: 1080 }),
            primary: true,
            scale: 1.0,
            width: 250.0,
            ..Default::default()
        }
    }

    #[test]
    fn sits_left_of_the_tray() {
        assert_eq!(geometry().strip(), RECT { left: 1440, top: 1035, right: 1690, bottom: 1077 });
        let without = Geometry { notification_area: None, ..geometry() };
        assert_eq!(without.strip().right, 1910);
    }

    #[test]
    fn makes_room_for_the_weather() {
        let g = Geometry { obstacle: Some(1550), ..geometry() };
        assert_eq!(g.strip().right, 1540);
        // On the left half it is no obstacle.
        assert_eq!(Geometry { obstacle: Some(12), ..geometry() }.strip().right, 1690);
        assert_eq!(Geometry { reserve: true, ..geometry() }.strip().right, 1690 - 168);
    }

    #[test]
    fn scales_and_stays_on_its_taskbar() {
        let bar = RECT { left: -2560, top: 1368, right: 0, bottom: 1440 };
        let g = Geometry { bar, notification_area: None, primary: false, scale: 1.5, ..geometry() };
        assert_eq!(g.strip(), RECT { left: -525, top: 1372, right: -150, bottom: 1435 });
        let narrow = Geometry { bar: RECT { left: 0, top: 0, right: 300, bottom: 48 }, ..geometry() };
        let narrow = Geometry { notification_area: None, width: 600.0, ..narrow };
        assert_eq!(narrow.strip().left, 8);
    }

    #[test]
    fn notices_a_taskbar_that_slid_away() {
        let screen = RECT { left: 0, top: 0, right: 1920, bottom: 1080 };
        let bar = |top| RECT { left: 0, top, right: 1920, bottom: top + 48 };
        assert!(!is_mostly_outside(bar(1032), screen));
        assert!(!is_mostly_outside(bar(1050), screen));
        assert!(is_mostly_outside(bar(1078), screen));
        assert!(is_mostly_outside(bar(1080), screen));
    }

    #[test]
    fn dragged_windows_stay_reachable() {
        let (x, y) = keep_on_screen(1_000_000, -1_000_000, 200, 40);
        // SAFETY: reads system values.
        unsafe {
            assert_eq!(x, GetSystemMetrics(SM_XVIRTUALSCREEN) + GetSystemMetrics(SM_CXVIRTUALSCREEN) - 200);
            assert_eq!(y, GetSystemMetrics(SM_YVIRTUALSCREEN));
        }
    }
}
