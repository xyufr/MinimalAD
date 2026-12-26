use crate::overlay::{CaptureOverlay, OverlayOutcome, WM_OVERLAY_DONE};
use crate::state::{AppState, NavTab, UiAction, WM_BG_RESULT};
use crate::views::{
    render_dev_overlay, render_installer_window, render_main_window, render_performance_flyout,
    render_taskbar_modes_preview,
};
use minimalad_core::i18n::Language;
use minimalad_core::theme::AppTheme;
use minimalad_installer::LaunchOptions;
use minimalad_performance::taskbar::{
    TaskbarMonitorHost, WM_TASKBAR_STRIP_CLICKED, WM_TASKBAR_STRIP_RCLICKED,
};
use minimalad_renderer::{RenderSurface, render_offscreen_bgra};
use minimalad_win32::dwm::apply_window_chrome;
use minimalad_win32::hotkey::{HotkeySpec, register_global_hotkey, unregister_global_hotkey};
use minimalad_win32::tray::{TrayIcon, WM_TRAY_CALLBACK};
use minimalad_win32::{get_window_dpi, to_wide};
use std::path::Path;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{BeginPaint, EndPaint, InvalidateRect, PAINTSTRUCT};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{VK_DOWN, VK_ESCAPE, VK_RETURN, VK_TAB, VK_UP};
use windows::Win32::UI::WindowsAndMessaging::{
    CW_USEDEFAULT, CreateMenu, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu,
    DestroyWindow, DispatchMessageW, GWLP_USERDATA, GetClientRect, GetCursorPos, GetMessageW,
    GetWindowLongPtrW, HTCAPTION, HTCLIENT, IDC_ARROW, KillTimer, LoadCursorW, MF_SEPARATOR,
    MF_STRING, MSG, PostQuitMessage, RegisterClassExW, SPI_GETWORKAREA, SW_HIDE, SW_RESTORE,
    SW_SHOW, SWP_NOSIZE, SWP_NOZORDER, SetForegroundWindow, SetTimer, SetWindowLongPtrW,
    SetWindowPos, ShowWindow, SystemParametersInfoW, TPM_BOTTOMALIGN, TPM_LEFTALIGN,
    TrackPopupMenu, TranslateMessage, WA_INACTIVE, WM_ACTIVATE, WM_CLOSE, WM_COMMAND, WM_DESTROY,
    WM_DPICHANGED, WM_HOTKEY, WM_KEYDOWN, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCHITTEST, WM_PAINT, WM_POWERBROADCAST, WM_RBUTTONUP, WM_SIZE,
    WM_TIMER, WNDCLASSEXW, WS_EX_APPWINDOW, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_OVERLAPPEDWINDOW,
    WS_POPUP, WS_VISIBLE,
};
use windows_core::PCWSTR;

const MAIN_CLASS: &str = "MinimalAD.RustNative.MainWindow";
const FLYOUT_CLASS: &str = "MinimalAD.RustNative.FlyoutWindow";
const DEV_HUD_CLASS: &str = "MinimalAD.RustNative.DevOverlay";
const TIMER_PERF: usize = 1;
const TIMER_ANIM: usize = 2;

const HOTKEY_SCREENSHOT: i32 = 0x4D41;
const HOTKEY_RECORDING: i32 = 0x4D42;
const HOTKEY_DEV_OVERLAY: i32 = 0x4D43;

const CMD_OPEN: usize = 1001;
const CMD_FLYOUT: usize = 1002;
const CMD_SCREENSHOT: usize = 1003;
const CMD_RECORD: usize = 1004;
const CMD_DEV_OVERLAY: usize = 1005;
const CMD_QUICK_SCAN: usize = 1006;
const CMD_EXIT: usize = 1099;

struct WindowHost {
    state: AppState,
    hwnd: HWND,
    surface: Option<RenderSurface>,
    flyout_hwnd: Option<HWND>,
    flyout_surface: Option<RenderSurface>,
    dev_hwnd: Option<HWND>,
    dev_surface: Option<RenderSurface>,
    overlay: Option<Box<CaptureOverlay>>,
    tray: Option<TrayIcon>,
    taskbar: Option<TaskbarMonitorHost>,
    installer_mode: bool,
    visible: bool,
    paused_for_power: bool,
    anim_timer_active: bool,
    exit_requested: bool,
    last_hovered_idx: Option<usize>,
}

impl WindowHost {
    fn open_screenshot_overlay(&mut self) {
        self.state.pending_capture_overlay = false;
        if self.overlay.is_some() {
            return;
        }
        // Close unpinned flyout before snapping screen so it doesn't obscure user content
        if self.state.flyout_open && !self.state.flyout_pinned {
            self.state.flyout_open = false;
            self.sync_secondary_windows();
        }
        match CaptureOverlay::open(self.hwnd) {
            Ok(ov) => self.overlay = Some(ov),
            Err(e) => {
                self.state.status_footer = format!("Screenshot failed: {e}");
                self.request_repaint();
            }
        }
    }

    fn process_pending_ui_requests(&mut self) {
        if self.state.pending_capture_overlay {
            self.open_screenshot_overlay();
        }
        if self.state.pending_open_dashboard {
            self.state.pending_open_dashboard = false;
            self.visible = true;
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_RESTORE);
                let _ = SetForegroundWindow(self.hwnd);
            }
            self.ensure_main_surface();
        }
    }
    fn ensure_main_surface(&mut self) {
        if self.surface.is_some() || !self.visible {
            return;
        }
        let dpi = get_window_dpi(self.hwnd) as f32;
        let mut rc = RECT::default();
        let _ = unsafe { GetClientRect(self.hwnd, &mut rc) };
        let cw = (rc.right - rc.left).max(1) as u32;
        let ch = (rc.bottom - rc.top).max(1) as u32;
        self.surface = RenderSurface::new(self.hwnd, cw, ch, dpi).ok();
    }

    fn apply_theme_chrome(&self) {
        let pal = self.state.prefs.theme.palette();
        let use_mica =
            pal.use_mica && self.state.prefs.use_mica && !self.state.prefs.low_power_opaque;
        let caption = if self.state.prefs.theme == AppTheme::Light {
            None
        } else {
            Some(pal.bg_primary)
        };
        apply_window_chrome(self.hwnd, pal.is_dark, caption, use_mica, false);
    }

    fn request_repaint(&mut self) {
        if self.visible {
            unsafe {
                let _ = InvalidateRect(Some(self.hwnd), None, false);
            }
        }
        if self.state.flyout_open
            && let Some(fh) = self.flyout_hwnd
        {
            unsafe {
                let _ = InvalidateRect(Some(fh), None, false);
            }
        }
        if self.state.dev_overlay_open
            && let Some(dh) = self.dev_hwnd
        {
            unsafe {
                let _ = InvalidateRect(Some(dh), None, false);
            }
        }
        self.sync_anim_timer();
    }

    fn sync_anim_timer(&mut self) {
        let need_anim = self.visible && self.state.nav_indicator_y.is_active();
        if need_anim && !self.anim_timer_active {
            unsafe {
                SetTimer(Some(self.hwnd), TIMER_ANIM, 16, None);
            }
            self.anim_timer_active = true;
        } else if !need_anim && self.anim_timer_active {
            unsafe {
                let _ = KillTimer(Some(self.hwnd), TIMER_ANIM);
            }
            self.anim_timer_active = false;
        }
    }

    fn paint_main(&mut self) {
        if !self.visible {
            return;
        }
        self.ensure_main_surface();
        let Some(surf) = self.surface.as_mut() else {
            return;
        };
        let (w, h) = surf.size_dip();
        let installer_mode = self.installer_mode;
        let state = &mut self.state;
        let _ = surf.render(|painter| {
            if installer_mode {
                render_installer_window(painter, state, w, h);
            } else {
                render_main_window(painter, state, w, h);
            }
        });
        self.sync_anim_timer();
    }

    fn sync_secondary_windows(&mut self) {
        let self_ptr = self as *mut WindowHost as isize;
        if self.state.flyout_open {
            let (fw, fh_px) = (464, 660);
            let (fx, fy) = work_area_bottom_right(fw, fh_px, 12);
            if self.flyout_hwnd.is_none() {
                let (fh, fs) =
                    create_popup_window(FLYOUT_CLASS, fx, fy, fw, fh_px, flyout_wnd_proc);
                if let Some(h) = fh {
                    unsafe {
                        SetWindowLongPtrW(h, GWLP_USERDATA, self_ptr);
                    }
                }
                self.flyout_hwnd = fh;
                self.flyout_surface = fs;
            } else if self.flyout_surface.is_none()
                && let Some(fh) = self.flyout_hwnd
            {
                let dpi = get_window_dpi(fh) as f32;
                let mut rc = RECT::default();
                let _ = unsafe { GetClientRect(fh, &mut rc) };
                let cw = (rc.right - rc.left).max(1) as u32;
                let ch = (rc.bottom - rc.top).max(1) as u32;
                self.flyout_surface = RenderSurface::new(fh, cw, ch, dpi).ok();
            }
            if let Some(fh) = self.flyout_hwnd {
                let is_dark = self.state.prefs.theme.palette().is_dark;
                apply_window_chrome(fh, is_dark, None, false, false);
                unsafe {
                    let _ = SetWindowPos(fh, None, fx, fy, 0, 0, SWP_NOSIZE | SWP_NOZORDER);
                    let _ = ShowWindow(fh, SW_SHOW);
                    let _ = SetForegroundWindow(fh);
                    let _ = InvalidateRect(Some(fh), None, false);
                }
            }
        } else {
            if let Some(fh) = self.flyout_hwnd {
                unsafe {
                    let _ = ShowWindow(fh, SW_HIDE);
                }
            }
            // Drop GPU swap chain & D3D11 device when Flyout is closed to minimize background Private Bytes
            self.flyout_surface = None;
        }

        if self.state.dev_overlay_open {
            let (dw, dh_px) = (320, 320);
            let (dx, dy) = work_area_top_right(dw, 16);
            if self.dev_hwnd.is_none() {
                let (dh, ds) =
                    create_popup_window(DEV_HUD_CLASS, dx, dy, dw, dh_px, dev_hud_wnd_proc);
                if let Some(h) = dh {
                    unsafe {
                        SetWindowLongPtrW(h, GWLP_USERDATA, self_ptr);
                    }
                }
                self.dev_hwnd = dh;
                self.dev_surface = ds;
            } else if self.dev_surface.is_none()
                && let Some(dh) = self.dev_hwnd
            {
                let dpi = get_window_dpi(dh) as f32;
                let mut rc = RECT::default();
                let _ = unsafe { GetClientRect(dh, &mut rc) };
                let cw = (rc.right - rc.left).max(1) as u32;
                let ch = (rc.bottom - rc.top).max(1) as u32;
                self.dev_surface = RenderSurface::new(dh, cw, ch, dpi).ok();
            }
            if let Some(dh) = self.dev_hwnd {
                unsafe {
                    let _ = ShowWindow(dh, SW_SHOW);
                    let _ = InvalidateRect(Some(dh), None, false);
                }
            }
        } else {
            if let Some(dh) = self.dev_hwnd {
                unsafe {
                    let _ = ShowWindow(dh, SW_HIDE);
                }
            }
            // Drop GPU surface when Developer Overlay is closed (zero background overhead)
            self.dev_surface = None;
        }
    }

    fn show_tray_menu(&self) {
        unsafe {
            let Ok(menu) = CreatePopupMenu() else {
                return;
            };
            let add = |id: usize, txt: &str| {
                let w = to_wide(txt);
                let _ = windows::Win32::UI::WindowsAndMessaging::AppendMenuW(
                    menu,
                    MF_STRING,
                    id,
                    PCWSTR(w.as_ptr()),
                );
            };
            add(CMD_OPEN, self.state.language.get("TrayOpen"));
            add(CMD_FLYOUT, self.state.language.get("PerfMenuOpenDetail"));
            add(CMD_SCREENSHOT, self.state.language.get("TrayScreenshot"));
            add(CMD_RECORD, self.state.language.get("TrayRecord"));
            add(CMD_DEV_OVERLAY, self.state.language.get("DevOverlayTitle"));
            let _ = windows::Win32::UI::WindowsAndMessaging::AppendMenuW(
                menu,
                MF_SEPARATOR,
                0,
                PCWSTR::null(),
            );
            add(CMD_QUICK_SCAN, self.state.language.get("TrayQuickScan"));
            let _ = windows::Win32::UI::WindowsAndMessaging::AppendMenuW(
                menu,
                MF_SEPARATOR,
                0,
                PCWSTR::null(),
            );
            add(CMD_EXIT, self.state.language.get("TrayExit"));

            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            let _ = SetForegroundWindow(self.hwnd);
            let _ = TrackPopupMenu(
                menu,
                TPM_LEFTALIGN | TPM_BOTTOMALIGN,
                pt.x,
                pt.y,
                Some(0),
                self.hwnd,
                None,
            );
            let _ = DestroyMenu(menu);
            let _ = CreateMenu;
        }
    }
}

/// Runs the native Win32/Direct2D GUI application loop.
pub fn run_gui(state: AppState, opts: &LaunchOptions) -> Result<(), String> {
    let hinst = unsafe { GetModuleHandleW(None).unwrap_or_default() };
    let cls_w = to_wide(MAIN_CLASS);
    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(main_wnd_proc),
        hInstance: hinst.into(),
        hCursor: unsafe { LoadCursorW(None, IDC_ARROW).unwrap_or_default() },
        lpszClassName: PCWSTR(cls_w.as_ptr()),
        ..Default::default()
    };
    unsafe {
        let _ = RegisterClassExW(&wc);
    }

    let (init_w, init_h, title) = if opts.install_ui {
        (680, 440, "MinimalAD Rust Native — Installer")
    } else {
        (1140, 740, "MinimalAD Rust Native")
    };
    let title_w = to_wide(title);
    let style = if opts.minimized {
        WS_OVERLAPPEDWINDOW
    } else {
        WS_OVERLAPPEDWINDOW | WS_VISIBLE
    };
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_APPWINDOW,
            PCWSTR(cls_w.as_ptr()),
            PCWSTR(title_w.as_ptr()),
            style,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            init_w,
            init_h,
            None,
            None,
            Some(hinst.into()),
            None,
        )
    }
    .map_err(|e| format!("CreateWindowExW failed: {e}"))?;

    // Lazily create D3D11/Direct2D GPU surface ONLY when the main window is visible.
    // In --minimized tray+taskbar mode, zero GPU driver DLLs or swap chains are allocated.
    let surface = if opts.minimized {
        None
    } else {
        let dpi = get_window_dpi(hwnd) as f32;
        let mut rc = RECT::default();
        let _ = unsafe { GetClientRect(hwnd, &mut rc) };
        let cw = (rc.right - rc.left).max(1) as u32;
        let ch = (rc.bottom - rc.top).max(1) as u32;
        RenderSurface::new(hwnd, cw, ch, dpi).ok()
    };

    let tray = if opts.install_ui {
        None
    } else {
        Some(TrayIcon::new(
            hwnd,
            "MinimalAD Rust Native",
            state.config.real_time_protection_enabled,
        ))
    };
    let taskbar = if opts.install_ui {
        None
    } else {
        Some(TaskbarMonitorHost::new(hwnd))
    };

    let mut state = state;
    state.notify_hwnd = Some(hwnd.0 as isize);

    let host = Box::new(WindowHost {
        state,
        hwnd,
        surface,
        flyout_hwnd: None,
        flyout_surface: None,
        dev_hwnd: None,
        dev_surface: None,
        overlay: None,
        tray,
        taskbar,
        installer_mode: opts.install_ui,
        visible: !opts.minimized,
        paused_for_power: false,
        anim_timer_active: false,
        exit_requested: false,
        last_hovered_idx: None,
    });
    let host_ptr = Box::into_raw(host);
    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, host_ptr as isize);
    }

    unsafe {
        (*host_ptr).apply_theme_chrome();
        if !opts.install_ui {
            (*host_ptr).state.spawn_refresh_service_telemetry();
            let ss_spec = HotkeySpec::parse(&(*host_ptr).state.prefs.screenshot_hotkey)
                .unwrap_or(HotkeySpec::DEFAULT_SCREENSHOT);
            let mut ss_label = ss_spec.format_display();
            if !register_global_hotkey(hwnd, HOTKEY_SCREENSHOT, ss_spec) {
                // Fallback if F1 is already claimed by another app (e.g., an older MinimalAD instance)
                let alt_f1 = HotkeySpec {
                    modifiers: 0x0001, // MOD_ALT
                    vk: ss_spec.vk,
                };
                if register_global_hotkey(hwnd, HOTKEY_SCREENSHOT, alt_f1) {
                    ss_label = format!("{} (F1 busy)", alt_f1.format_display());
                } else {
                    ss_label = "F1 unavailable (claimed by another app)".to_string();
                }
            }
            let rec_spec = HotkeySpec::parse(&(*host_ptr).state.prefs.recording_hotkey)
                .unwrap_or(HotkeySpec::DEFAULT_RECORDING);
            let _ = register_global_hotkey(hwnd, HOTKEY_RECORDING, rec_spec);
            let _ =
                register_global_hotkey(hwnd, HOTKEY_DEV_OVERLAY, HotkeySpec::DEFAULT_DEV_OVERLAY);
            (*host_ptr).state.status_footer = format!(
                "{} • Screenshot: {} • Record: {}",
                (*host_ptr).state.language.get("FooterReady"),
                ss_label,
                rec_spec.format_display()
            );
            let interval = (*host_ptr)
                .state
                .config
                .performance_monitor
                .refresh_interval_ms;
            SetTimer(Some(hwnd), TIMER_PERF, interval, None);
        }
        if opts.show_performance {
            (*host_ptr).state.flyout_open = true;
            (*host_ptr).sync_secondary_windows();
        }
        (*host_ptr).request_repaint();
    }

    let mut msg = MSG::default();
    unsafe {
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        unregister_global_hotkey(hwnd, HOTKEY_SCREENSHOT);
        unregister_global_hotkey(hwnd, HOTKEY_RECORDING);
        unregister_global_hotkey(hwnd, HOTKEY_DEV_OVERLAY);
        let _ = Box::from_raw(host_ptr);
    }
    Ok(())
}

fn work_area_bottom_right(w: i32, h: i32, margin: i32) -> (i32, i32) {
    let mut wa = RECT::default();
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some(&mut wa as *mut RECT as *mut std::ffi::c_void),
            Default::default(),
        )
        .is_ok()
    };
    if ok {
        (
            (wa.right - w - margin).max(wa.left + margin),
            (wa.bottom - h - margin).max(wa.top + margin),
        )
    } else {
        (80, 80)
    }
}

fn work_area_top_right(w: i32, margin: i32) -> (i32, i32) {
    let mut wa = RECT::default();
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some(&mut wa as *mut RECT as *mut std::ffi::c_void),
            Default::default(),
        )
        .is_ok()
    };
    if ok {
        (
            (wa.right - w - margin).max(wa.left + margin),
            wa.top + margin,
        )
    } else {
        (80, 80)
    }
}

fn create_popup_window(
    class_name: &str,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    proc: unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT,
) -> (Option<HWND>, Option<RenderSurface>) {
    let hinst = unsafe { GetModuleHandleW(None).unwrap_or_default() };
    let cls_w = to_wide(class_name);
    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(proc),
        hInstance: hinst.into(),
        hCursor: unsafe { LoadCursorW(None, IDC_ARROW).unwrap_or_default() },
        lpszClassName: PCWSTR(cls_w.as_ptr()),
        ..Default::default()
    };
    unsafe {
        let _ = RegisterClassExW(&wc);
    }
    let Ok(hwnd) = (unsafe {
        CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            PCWSTR(cls_w.as_ptr()),
            PCWSTR::null(),
            WS_POPUP,
            x,
            y,
            w,
            h,
            None,
            None,
            Some(hinst.into()),
            None,
        )
    }) else {
        return (None, None);
    };
    apply_window_chrome(hwnd, true, None, false, false);
    let dpi = get_window_dpi(hwnd) as f32;
    let surf = RenderSurface::new(hwnd, w as u32, h as u32, dpi).ok();
    (Some(hwnd), surf)
}

unsafe extern "system" fn main_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut WindowHost;
    if ptr.is_null() {
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    let host = unsafe { &mut *ptr };

    // Handle Explorer restart ("TaskbarCreated")
    if let Some(tb) = host.taskbar.as_mut()
        && msg == tb.taskbar_created_msg()
    {
        tb.handle_explorer_restarted();
        return LRESULT(0);
    }

    match msg {
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            unsafe {
                BeginPaint(hwnd, &mut ps);
            }
            host.paint_main();
            unsafe {
                let _ = EndPaint(hwnd, &ps);
            }
            LRESULT(0)
        }
        WM_SIZE => {
            let w = (lparam.0 & 0xFFFF) as u32;
            let h = ((lparam.0 >> 16) & 0xFFFF) as u32;
            if w > 0
                && h > 0
                && let Some(s) = host.surface.as_mut()
            {
                let _ = s.resize(w, h);
                host.request_repaint();
            }
            LRESULT(0)
        }
        WM_DPICHANGED => {
            let new_dpi = (wparam.0 & 0xFFFF) as f32;
            if let Some(s) = host.surface.as_mut() {
                s.set_dpi(new_dpi);
            }
            host.request_repaint();
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let scale = get_window_dpi(hwnd) as f32 / 96.0;
            let x = (lparam.0 as i16) as f32 / scale;
            let y = ((lparam.0 >> 16) as i16) as f32 / scale;
            host.state.mouse_x = x;
            host.state.mouse_y = y;
            let hovered = host
                .state
                .hit_targets
                .iter()
                .rposition(|t| t.rect.contains(x, y));
            if hovered != host.last_hovered_idx {
                host.last_hovered_idx = hovered;
                host.request_repaint();
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            host.state.mouse_down = true;
            host.request_repaint();
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            host.state.mouse_down = false;
            let scale = get_window_dpi(hwnd) as f32 / 96.0;
            let x = (lparam.0 as i16) as f32 / scale;
            let y = ((lparam.0 >> 16) as i16) as f32 / scale;
            let hit = host
                .state
                .hit_targets
                .iter()
                .rev()
                .find(|t| t.rect.contains(x, y))
                .map(|t| t.action.clone());
            if let Some(act) = hit {
                host.state.handle_action(act);
                host.apply_theme_chrome();
                host.sync_secondary_windows();
                host.process_pending_ui_requests();
            }
            host.request_repaint();
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) as i16) as f32;
            host.state.scroll_y = (host.state.scroll_y - delta * 0.4).clamp(0.0, 2400.0);
            host.request_repaint();
            LRESULT(0)
        }
        WM_BG_RESULT => {
            if host.state.drain_bg_events() {
                host.request_repaint();
            }
            LRESULT(0)
        }
        WM_OVERLAY_DONE => {
            if let Some(mut ov) = host.overlay.take()
                && let Some(outcome) = ov.outcome.take()
            {
                match outcome {
                    OverlayOutcome::Cancelled => {
                        host.state.status_footer = "Screenshot cancelled".to_string();
                    }
                    OverlayOutcome::Copied { frame, status } => {
                        host.state.last_capture = Some(frame);
                        host.state.status_footer = status;
                    }
                    OverlayOutcome::Saved { frame, status } => {
                        host.state.last_capture = Some(frame);
                        host.state.status_footer = status;
                    }
                    OverlayOutcome::RunOcr { frame } => {
                        host.state.spawn_ocr_for_frame(frame);
                        host.visible = true;
                        unsafe {
                            let _ = ShowWindow(hwnd, SW_RESTORE);
                            let _ = SetForegroundWindow(hwnd);
                        }
                        host.ensure_main_surface();
                    }
                }
                host.request_repaint();
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            let vk = wparam.0 as u16;
            if vk == VK_DOWN.0 || vk == VK_TAB.0 {
                let idx = NavTab::ALL
                    .iter()
                    .position(|&t| t == host.state.active_tab)
                    .unwrap_or(0);
                let next = NavTab::ALL[(idx + 1) % NavTab::ALL.len()];
                host.state.handle_action(UiAction::SelectNav(next));
                host.request_repaint();
            } else if vk == VK_UP.0 {
                let idx = NavTab::ALL
                    .iter()
                    .position(|&t| t == host.state.active_tab)
                    .unwrap_or(0);
                let prev = NavTab::ALL[(idx + NavTab::ALL.len() - 1) % NavTab::ALL.len()];
                host.state.handle_action(UiAction::SelectNav(prev));
                host.request_repaint();
            } else if vk == VK_ESCAPE.0 && host.state.flyout_open && !host.state.flyout_pinned {
                host.state.flyout_open = false;
                host.sync_secondary_windows();
            } else if vk == VK_RETURN.0 && host.installer_mode {
                host.state.handle_action(UiAction::InstallerStartInstall);
                host.request_repaint();
            }
            LRESULT(0)
        }
        WM_TIMER => {
            if wparam.0 == TIMER_ANIM {
                host.request_repaint();
            } else if wparam.0 == TIMER_PERF && !host.paused_for_power {
                let stats = host.surface.as_ref().map(|s| s.stats()).unwrap_or_default();
                host.state.sample_performance_tick(
                    host.visible,
                    stats.last_render_us,
                    stats.last_frame_us,
                    stats.estimated_fps,
                );
                let spark = host.state.sparkline_points();
                if let Some(tb) = host.taskbar.as_mut() {
                    tb.update(
                        &host.state.perf,
                        &spark,
                        &host.state.config.performance_monitor,
                        hwnd,
                    );
                }
                if let Some(tray) = host.tray.as_mut() {
                    let tip = TaskbarMonitorHost::format_tray_summary(
                        &host.state.perf,
                        &host.state.config.performance_monitor,
                    );
                    tray.update(&tip, host.state.config.real_time_protection_enabled);
                }
                if (host.visible
                    && matches!(
                        host.state.active_tab,
                        NavTab::Overview | NavTab::Performance
                    ))
                    || host.state.flyout_open
                    || host.state.dev_overlay_open
                {
                    host.request_repaint();
                }
            }
            LRESULT(0)
        }
        WM_HOTKEY => {
            match wparam.0 as i32 {
                HOTKEY_SCREENSHOT => {
                    host.open_screenshot_overlay();
                }
                HOTKEY_RECORDING => host.state.handle_action(UiAction::ToggleRecording),
                HOTKEY_DEV_OVERLAY => {
                    host.state.handle_action(UiAction::ToggleDevOverlay);
                    host.sync_secondary_windows();
                }
                _ => {}
            }
            host.request_repaint();
            LRESULT(0)
        }
        WM_TASKBAR_STRIP_CLICKED => {
            host.state.flyout_open = !host.state.flyout_open;
            host.sync_secondary_windows();
            host.request_repaint();
            LRESULT(0)
        }
        WM_TASKBAR_STRIP_RCLICKED => {
            host.show_tray_menu();
            LRESULT(0)
        }
        WM_TRAY_CALLBACK => {
            let ev = (lparam.0 & 0xFFFF) as u32;
            if ev == WM_LBUTTONDBLCLK {
                host.visible = true;
                unsafe {
                    let _ = ShowWindow(hwnd, SW_RESTORE);
                    let _ = SetForegroundWindow(hwnd);
                }
                host.request_repaint();
            } else if ev == WM_RBUTTONUP {
                host.show_tray_menu();
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            let id = wparam.0 & 0xFFFF;
            match id {
                CMD_OPEN => {
                    host.visible = true;
                    unsafe {
                        let _ = ShowWindow(hwnd, SW_RESTORE);
                        let _ = SetForegroundWindow(hwnd);
                    }
                    host.request_repaint();
                }
                CMD_FLYOUT => {
                    host.state.flyout_open = !host.state.flyout_open;
                    host.sync_secondary_windows();
                    host.request_repaint();
                }
                CMD_SCREENSHOT => {
                    host.open_screenshot_overlay();
                }
                CMD_RECORD => host.state.handle_action(UiAction::ToggleRecording),
                CMD_DEV_OVERLAY => {
                    host.state.handle_action(UiAction::ToggleDevOverlay);
                    host.sync_secondary_windows();
                }
                CMD_QUICK_SCAN => host.state.handle_action(UiAction::QuickScanDownloads),
                CMD_EXIT => {
                    host.exit_requested = true;
                    unsafe {
                        let _ = DestroyWindow(hwnd);
                    }
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_POWERBROADCAST => {
            // PBT_APMSUSPEND = 4, PBT_APMRESUMEAUTOMATIC = 18
            if wparam.0 == 4 {
                host.paused_for_power = true;
            } else if wparam.0 == 18 {
                host.paused_for_power = false;
            }
            LRESULT(1)
        }
        WM_CLOSE => {
            if host.installer_mode || host.exit_requested {
                unsafe {
                    let _ = DestroyWindow(hwnd);
                }
            } else {
                // Hide to system tray, drop disk scan tree & release GPU swap chain completely
                host.visible = false;
                host.state.disk_tree = None;
                host.surface = None;
                unsafe {
                    let _ = ShowWindow(hwnd, SW_HIDE);
                }
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            if let Some(fh) = host.flyout_hwnd {
                unsafe {
                    let _ = DestroyWindow(fh);
                }
            }
            if let Some(dh) = host.dev_hwnd {
                unsafe {
                    let _ = DestroyWindow(dh);
                }
            }
            unsafe {
                PostQuitMessage(0);
            }
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

unsafe extern "system" fn flyout_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut WindowHost;
    if ptr.is_null() {
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    let host = unsafe { &mut *ptr };
    match msg {
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            unsafe {
                BeginPaint(hwnd, &mut ps);
            }
            if let Some(surf) = host.flyout_surface.as_mut() {
                let (w, h) = surf.size_dip();
                let st = &mut host.state;
                let _ = surf.render(|p| render_performance_flyout(p, st, w, h));
            }
            unsafe {
                let _ = EndPaint(hwnd, &ps);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let scale = get_window_dpi(hwnd) as f32 / 96.0;
            let x = (lparam.0 as i16) as f32 / scale;
            let y = ((lparam.0 >> 16) as i16) as f32 / scale;
            let hit = host
                .state
                .flyout_hit_targets
                .iter()
                .rev()
                .find(|t| t.rect.contains(x, y))
                .map(|t| t.action.clone());
            if let Some(act) = hit {
                host.state.handle_action(act);
                host.sync_secondary_windows();
                host.process_pending_ui_requests();
                host.request_repaint();
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            if wparam.0 as u16 == VK_ESCAPE.0 {
                host.state.flyout_open = false;
                host.sync_secondary_windows();
            }
            LRESULT(0)
        }
        WM_ACTIVATE => {
            if (wparam.0 & 0xFFFF) as u32 == WA_INACTIVE && !host.state.flyout_pinned {
                host.state.flyout_open = false;
                host.sync_secondary_windows();
            }
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

unsafe extern "system" fn dev_hud_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut WindowHost;
    if ptr.is_null() {
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    let host = unsafe { &mut *ptr };
    match msg {
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            unsafe {
                BeginPaint(hwnd, &mut ps);
            }
            if let Some(surf) = host.dev_surface.as_mut() {
                let (w, h) = surf.size_dip();
                let st = &mut host.state;
                let _ = surf.render(|p| render_dev_overlay(p, st, w, h));
            }
            unsafe {
                let _ = EndPaint(hwnd, &ps);
            }
            LRESULT(0)
        }
        WM_NCHITTEST => {
            // Allow dragging the HUD from anywhere except the close button in the top-right
            let scale = get_window_dpi(hwnd) as f32 / 96.0;
            let mut pt = POINT {
                x: (lparam.0 as i16) as i32,
                y: ((lparam.0 >> 16) as i16) as i32,
            };
            unsafe {
                let _ = windows::Win32::Graphics::Gdi::ScreenToClient(hwnd, &mut pt);
            }
            let x = pt.x as f32 / scale;
            let y = pt.y as f32 / scale;
            let on_btn = host
                .state
                .dev_hit_targets
                .iter()
                .any(|t| t.rect.contains(x, y));
            LRESULT(if on_btn { HTCLIENT } else { HTCAPTION } as isize)
        }
        WM_LBUTTONUP => {
            let scale = get_window_dpi(hwnd) as f32 / 96.0;
            let x = (lparam.0 as i16) as f32 / scale;
            let y = ((lparam.0 >> 16) as i16) as f32 / scale;
            let hit = host
                .state
                .dev_hit_targets
                .iter()
                .rev()
                .find(|t| t.rect.contains(x, y))
                .map(|t| t.action.clone());
            if let Some(act) = hit {
                host.state.handle_action(act);
                host.sync_secondary_windows();
                host.request_repaint();
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            if wparam.0 as u16 == VK_ESCAPE.0 {
                host.state.dev_overlay_open = false;
                host.sync_secondary_windows();
            }
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

/// Automated real Direct2D + DirectWrite visual QA exporter: renders every major view,
/// theme (Light/Sunny/Dark), language (EN/FR/ZH), DPI (100% & 150%), Treemap, Flyout,
/// Taskbar Modes, Dev Overlay, and Installer UI to PNG files in `out_dir`.
pub fn capture_all_ui_screenshots(state: &mut AppState, out_dir: &Path) -> Result<usize, String> {
    std::fs::create_dir_all(out_dir).map_err(|e| e.to_string())?;
    // Seed realistic live telemetry history with detail panel open so per-core CPU & Top 10 processes populate
    state.language = Language::EnUs;
    state.update_status = state.language.get("UpdateCheck").to_string();
    state.flyout_open = true;
    state.dev_overlay_open = true;
    for _ in 0..24 {
        state.sample_performance_tick(true, 1200, 1800, 60.0);
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    // Load real startup, cleanup, and a real local directory scan synchronously for offline QA
    state.load_qa_sync_data();
    state.handle_action(UiAction::SelectNav(NavTab::Overview));

    let save_png = |name: &str, w: u32, h: u32, bgra: Vec<u8>| -> Result<(), String> {
        let mut rgba = vec![0u8; bgra.len()];
        for (src, dst) in bgra
            .as_chunks::<4>()
            .0
            .iter()
            .zip(rgba.as_chunks_mut::<4>().0)
        {
            dst[0] = src[2];
            dst[1] = src[1];
            dst[2] = src[0];
            dst[3] = 255;
        }
        let img = image::RgbaImage::from_raw(w, h, rgba).ok_or("bad rgba")?;
        img.save(out_dir.join(name)).map_err(|e| e.to_string())
    };

    let mut count = 0usize;

    // 1. Overview in all 3 themes (Light, Sunny, Dark)
    for (theme, fname) in [
        (AppTheme::Light, "01-overview-light.png"),
        (AppTheme::Sunny, "02-overview-sunny.png"),
        (AppTheme::Dark, "03-overview-dark.png"),
    ] {
        state.prefs.theme = theme;
        state.active_tab = NavTab::Overview;
        state.nav_indicator_y = minimalad_renderer::layout::Tween::settled(0.0);
        let buf = render_offscreen_bgra(1140, 740, 96.0, |p| {
            render_main_window(p, state, 1140.0, 740.0);
        })
        .map_err(|e| e.to_string())?;
        save_png(fname, 1140, 740, buf)?;
        count += 1;
    }

    // 2. Key feature screens in Sunny & Dark/Light
    let screens = [
        (
            NavTab::Performance,
            AppTheme::Dark,
            "04-performance-dark.png",
        ),
        (
            NavTab::DiskUsage,
            AppTheme::Sunny,
            "05-disk-treemap-sunny.png",
        ),
        (NavTab::Cleanup, AppTheme::Light, "06-cleanup-light.png"),
        (NavTab::Startup, AppTheme::Light, "07-startup-light.png"),
        (
            NavTab::Screenshot,
            AppTheme::Dark,
            "08-screenshot-ocr-dark.png",
        ),
        (NavTab::Recording, AppTheme::Dark, "09-recording-dark.png"),
        (NavTab::Settings, AppTheme::Sunny, "10-settings-sunny.png"),
    ];
    for (tab, theme, fname) in screens {
        state.prefs.theme = theme;
        state.active_tab = tab;
        let idx = NavTab::ALL.iter().position(|&t| t == tab).unwrap_or(0);
        state.nav_indicator_y = minimalad_renderer::layout::Tween::settled(idx as f32 * 42.0);
        let buf = render_offscreen_bgra(1140, 740, 96.0, |p| {
            render_main_window(p, state, 1140.0, 740.0);
        })
        .map_err(|e| e.to_string())?;
        save_png(fname, 1140, 740, buf)?;
        count += 1;
    }

    // 3. French & Simplified Chinese localization verification (checks for text truncation/overflow)
    for (lang, fname) in [
        (Language::FrFr, "11-overview-french.png"),
        (Language::ZhCn, "12-overview-zh-cn.png"),
    ] {
        state.language = lang;
        state.update_status = lang.get("UpdateCheck").to_string();
        state.prefs.theme = AppTheme::Light;
        state.active_tab = NavTab::Overview;
        state.nav_indicator_y = minimalad_renderer::layout::Tween::settled(0.0);
        let buf = render_offscreen_bgra(1140, 740, 96.0, |p| {
            render_main_window(p, state, 1140.0, 740.0);
        })
        .map_err(|e| e.to_string())?;
        save_png(fname, 1140, 740, buf)?;
        count += 1;
    }
    state.language = Language::EnUs;
    state.update_status = state.language.get("UpdateCheck").to_string();

    // 4. High DPI 150% (144 DPI) verification
    state.prefs.theme = AppTheme::Sunny;
    state.active_tab = NavTab::DiskUsage;
    let buf_hidpi = render_offscreen_bgra(1710, 1110, 144.0, |p| {
        render_main_window(p, state, 1140.0, 740.0);
    })
    .map_err(|e| e.to_string())?;
    save_png("13-hidpi-150pct-disk-treemap.png", 1710, 1110, buf_hidpi)?;
    count += 1;

    // 5. Performance Flyout (macOS Stats style)
    state.prefs.theme = AppTheme::Sunny;
    let fly = render_offscreen_bgra(464, 660, 96.0, |p| {
        render_performance_flyout(p, state, 464.0, 660.0);
    })
    .map_err(|e| e.to_string())?;
    save_png("14-performance-flyout-sunny.png", 464, 660, fly)?;
    count += 1;

    // 6. Taskbar Monitor (Compact / Standard / Graph)
    let tb = render_offscreen_bgra(620, 300, 96.0, |p| {
        render_taskbar_modes_preview(p, state, 620.0, 300.0);
    })
    .map_err(|e| e.to_string())?;
    save_png("15-taskbar-monitor-modes.png", 620, 300, tb)?;
    count += 1;

    // 7. Native One-Click Installer UI
    state.prefs.theme = AppTheme::Light;
    let inst = render_offscreen_bgra(680, 440, 96.0, |p| {
        render_installer_window(p, state, 680.0, 440.0);
    })
    .map_err(|e| e.to_string())?;
    save_png("16-native-installer.png", 680, 440, inst)?;
    count += 1;

    // 8. Developer Performance Overlay HUD
    let hud = render_offscreen_bgra(320, 320, 96.0, |p| {
        render_dev_overlay(p, state, 320.0, 320.0);
    })
    .map_err(|e| e.to_string())?;
    save_png("17-developer-perf-hud.png", 320, 320, hud)?;
    count += 1;

    Ok(count)
}
