//! The whole monitor UI with real windows and real measurements, but its own log file and no saved settings.
//! One test, because windows, theme and message queue belong to the thread.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use minimalad_core::config::{PerformanceMonitorConfig, TaskbarPlacementMode};
use minimalad_performance::Monitor;
use minimalad_toolkit::window::initialize;
use minimalad_view_monitor::{MonitorHost, MonitorUi};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::VK_ESCAPE;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::BOOL;

/// Handles messages until `done`, at most five seconds.
fn until(mut done: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + Duration::from_secs(5);
    loop {
        let mut message = MSG::default();
        // SAFETY: handles the queue of this thread.
        unsafe {
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&message);
            }
        }
        if done() {
            return true;
        }
        if Instant::now() > end {
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// The visible windows of this thread.
fn windows() -> Vec<HWND> {
    extern "system" fn add(hwnd: HWND, list: LPARAM) -> BOOL {
        // SAFETY: `list` is the vector below, which outlives the enumeration.
        unsafe {
            if IsWindowVisible(hwnd).as_bool() {
                (*(list.0 as *mut Vec<HWND>)).push(hwnd);
            }
        }
        true.into()
    }
    let mut list = Vec::new();
    // SAFETY: the callback only runs during the call.
    let _ = unsafe { EnumThreadWindows(GetCurrentThreadId(), Some(add), LPARAM(&raw mut list as isize)) };
    list
}

#[test]
fn strip_panel_and_overlay_come_and_go() {
    initialize();
    let folder = std::env::temp_dir().join(format!("minimalad-view-monitor-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let config = PerformanceMonitorConfig {
        placement_mode: TaskbarPlacementMode::FloatingDocked,
        floating_x: Some(200),
        floating_y: Some(200),
        refresh_interval_ms: 500,
        ..Default::default()
    };
    let samples = Rc::new(Cell::new(0));
    let saves = Rc::new(Cell::new(0));
    let tip = Rc::new(RefCell::new(None::<String>));
    let host = MonitorHost {
        save_config: Rc::new({
            let saves = saves.clone();
            move |_| saves.set(saves.get() + 1)
        }),
        open_settings: Rc::new(|| ()),
        open_main: Rc::new(|| ()),
        tray_tip: Rc::new({
            let tip = tip.clone();
            move |text| *tip.borrow_mut() = text.map(str::to_owned)
        }),
        notify: Rc::new(|_, _| ()),
        sampled: Rc::new({
            let samples = samples.clone();
            move || samples.set(samples.get() + 1)
        }),
        autostart: Rc::new(|| false),
        set_autostart: Rc::new(|_| panic!("nobody asked for it")),
        save_overlay: Rc::new(|_| ()),
    };
    let monitor = Arc::new(Monitor::new(config.clone(), folder.join("alerts.jsonl")).unwrap());
    let ui = MonitorUi::new(monitor.clone(), host).unwrap();
    assert!(ui.strips().is_empty(), "nothing may lie on the taskbar before this thread handles messages");

    assert!(until(|| samples.get() >= 2 && monitor.latest().is_some()), "samples have to arrive");
    assert_eq!(ui.strips().len(), 1);

    // A click on the strip opens the panel, Escape closes it.
    let strip = windows();
    assert_eq!(strip.len(), 1);
    let at = LPARAM(12 | 12 << 16);
    // SAFETY: the window belongs to this thread.
    unsafe {
        SendMessageW(strip[0], WM_MOUSEMOVE, None, Some(at));
        SendMessageW(strip[0], WM_LBUTTONDOWN, Some(WPARAM(1)), Some(at));
        SendMessageW(strip[0], WM_LBUTTONUP, None, Some(at));
    }
    assert!(until(|| ui.is_flyout_open()), "the click has to open the panel");
    ui.pin_flyout(true);
    let panel = windows().into_iter().find(|w| *w != strip[0]).unwrap();
    // SAFETY: as above.
    unsafe { SendMessageW(panel, WM_KEYDOWN, Some(WPARAM(VK_ESCAPE.0.into())), None) };
    assert!(until(|| !ui.is_flyout_open()), "Escape has to close the panel");

    // The overlay measures only while it is shown.
    let telemetry = ui.telemetry();
    assert!(!telemetry.is_on());
    ui.toggle_overlay();
    assert!(ui.is_overlay_on() && telemetry.is_on());
    let before = samples.get();
    assert!(until(|| samples.get() > before + 1));
    ui.toggle_overlay();
    assert!(!ui.is_overlay_on() && !telemetry.is_on());

    // On the taskbar it stays a window of its own. As a child it would stop Explorer whenever this program is busy.
    ui.apply_config(&PerformanceMonitorConfig {
        placement_mode: TaskbarPlacementMode::TaskbarEmbedded,
        show_on_secondary_taskbars: true,
        ..config.clone()
    });
    for strip in windows() {
        // SAFETY: plain queries of own windows.
        unsafe {
            assert_eq!(GetAncestor(strip, GA_PARENT), GetDesktopWindow());
            assert!(GetWindow(strip, GW_OWNER).is_err());
            assert_eq!(GetWindowLongPtrW(strip, GWL_STYLE) & WS_CHILD.0 as isize, 0);
        }
    }

    // Only a tooltip, then nothing at all.
    ui.apply_config(&PerformanceMonitorConfig { placement_mode: TaskbarPlacementMode::TrayOnly, ..config.clone() });
    assert!(ui.strips().is_empty());
    assert!(until(|| tip.borrow().as_ref().is_some_and(|t| t.starts_with("CPU "))));
    ui.apply_config(&PerformanceMonitorConfig { enabled: false, ..config });
    assert!(until(|| tip.borrow().is_none()));
    assert_eq!(saves.get(), 0, "only the user's own changes are saved");

    drop(ui);
    until(|| windows().is_empty());
    assert!(windows().is_empty());
    drop(monitor);
    let _ = std::fs::remove_dir_all(&folder);
}
