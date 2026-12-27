//! The taskbar strip, the performance flyout, the settings page of the monitor and the developer overlay.
//!
//! The shell owns one [`MonitorUi`] on its UI thread. It creates and moves its own windows, follows Explorer, the
//! display and the power state by itself, and asks for everything else through [`MonitorHost`].

mod flyout;
mod overlay;
mod settings;
mod strip;
mod taskbar;
mod telemetry;
mod texts;

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::sync::{Arc, Mutex};

use minimalad_core::config::{PerfMetricKind, PerformanceMonitorConfig, TaskbarDisplayMode, TaskbarPlacementMode};
use minimalad_core::i18n::t;
use minimalad_core::tf;
use minimalad_performance::{HistoryPoint, Monitor, PauseReason, Snapshot, SpikeIncident};
use minimalad_toolkit::tray::{NativeItem, native_menu};
use minimalad_toolkit::window::{Kind, Place};
use minimalad_toolkit::*;
use windows::Win32::Foundation::{HANDLE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::System::Power::{POWERBROADCAST_SETTING, RegisterPowerSettingNotification};
use windows::Win32::System::RemoteDesktop::{
    NOTIFY_FOR_THIS_SESSION, WTSRegisterSessionNotification, WTSUnRegisterSessionNotification,
};
use windows::Win32::UI::Accessibility::HWINEVENTHOOK;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{GUID, Result, w};

pub use overlay::{OverlaySettings, Record, Recording};
pub use settings::MonitorPage;
pub use telemetry::{CountingAllocator, Telemetry};

use strip::{Content, SPARK, StripEvent, StripView};

/// What the monitor needs from the application. All of it is called on the UI thread, outside of any `ui`.
#[derive(Clone)]
pub struct MonitorHost {
    /// Write the changed settings to `config.json`. Called after menu choices, a drag of the strip and Save.
    pub save_config: Rc<dyn Fn(&PerformanceMonitorConfig)>,
    /// Show the page made by [`MonitorUi::page`].
    pub open_settings: Rc<dyn Fn()>,
    /// Show the main window.
    pub open_main: Rc<dyn Fn()>,
    /// Text for the tray icon in the tray-only mode, `None` for the usual one. Only called when it changes.
    pub tray_tip: Rc<dyn Fn(Option<&str>)>,
    /// Show a Windows notification with this title and text: Defender used much CPU for a long time.
    pub notify: Rc<dyn Fn(&str, &str)>,
    /// A new sample is there, [`Monitor::latest`] has it. Called on the UI thread after each sample,
    /// when this crate has shown it: [`MonitorUi::new`] takes over the notifier of the monitor.
    pub sampled: Rc<dyn Fn()>,
    /// Whether MinimalAD starts with Windows. Called when the settings page appears.
    pub autostart: Rc<dyn Fn() -> bool>,
    /// Turns that on or off. False when it failed.
    pub set_autostart: Rc<dyn Fn(bool) -> bool>,
    /// Remember where and how the developer overlay was shown. Pass it to [`MonitorUi::set_overlay_settings`] later.
    pub save_overlay: Rc<dyn Fn(&OverlaySettings)>,
}

struct Strip {
    /// The taskbar it belongs to; none when Explorer is not running.
    bar: Option<HWND>,
    primary: bool,
    window: Window,
    view: Rc<RefCell<StripView>>,
    /// In units. Depends on the settings only.
    width: f32,
    placed: Option<(RECT, u32)>,
}

pub(crate) struct Inner {
    pub monitor: Arc<Monitor>,
    pub host: MonitorHost,
    pub telemetry: Telemetry,
    config: RefCell<Rc<PerformanceMonitorConfig>>,
    snapshot: RefCell<Option<Rc<Snapshot>>>,
    pub taskbar_is_light: Cell<bool>,
    widgets_on_the_right: Cell<bool>,
    probe: RefCell<taskbar::ObstacleProbe>,
    /// Set once this thread handles messages. Before that, nothing may lie on the taskbar.
    live: Cell<bool>,
    follower: RefCell<Option<taskbar::Follower>>,
    /// The strips will be looked after when the current event is done.
    following: Cell<bool>,
    strips: RefCell<Vec<Strip>>,
    pub flyout: flyout::SharedFlyout,
    pub page: RefCell<settings::SharedState>,
    overlay: RefCell<Option<(Window, Rc<RefCell<overlay::Overlay>>)>>,
    overlay_settings: Cell<OverlaySettings>,
    tip: RefCell<Option<String>>,
    alert: Arc<Mutex<Option<SpikeIncident>>>,
    /// Hidden. Gets the messages Windows sends to top-level windows, and owns the menus.
    hub: RefCell<Option<Window>>,
    this: Weak<Inner>,
}

thread_local!(static FOLLOWED: RefCell<Weak<Inner>> = const { RefCell::new(Weak::new()) });

unsafe extern "system" fn windows_changed(
    _: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    object: i32,
    _: i32,
    _: u32,
    _: u32,
) {
    let Some(inner) = FOLLOWED.with_borrow(Weak::upgrade) else { return };
    let is_bar = || inner.strips.try_borrow().is_ok_and(|all| all.iter().any(|s| s.bar == Some(hwnd)));
    if event == EVENT_SYSTEM_FOREGROUND || (object == OBJID_WINDOW.0 && is_bar()) {
        inner.follow();
    }
}

/// Whether the strip looks like a part of the taskbar, without a surface of its own.
fn is_seamless(config: &PerformanceMonitorConfig) -> bool {
    config.placement_mode == TaskbarPlacementMode::TaskbarEmbedded
}

/// Where the user dragged the floating strip.
fn dragged_to(config: &PerformanceMonitorConfig) -> Option<(i32, i32)> {
    let floating = config.placement_mode == TaskbarPlacementMode::FloatingDocked;
    config.floating_x.zip(config.floating_y).filter(|_| floating)
}

/// Turns off everything it opened when it is dropped. The [`Monitor`] stays as it is.
pub struct MonitorUi(Rc<Inner>);

impl MonitorUi {
    /// Shows the strip and starts the monitor, as far as its configuration asks for it.
    pub fn new(monitor: Arc<Monitor>, host: MonitorHost) -> Result<Self> {
        let config = Rc::new(monitor.config());
        let alert = Arc::new(Mutex::new(None));
        let inner = Rc::new_cyclic(|this: &Weak<Inner>| Inner {
            monitor,
            host,
            telemetry: Telemetry::default(),
            config: RefCell::new(config),
            snapshot: RefCell::default(),
            taskbar_is_light: Cell::new(taskbar::is_light()),
            widgets_on_the_right: Cell::new(taskbar::widgets_are_on_the_right()),
            probe: RefCell::default(),
            live: Cell::new(false),
            follower: RefCell::new(None),
            following: Cell::new(false),
            strips: RefCell::default(),
            flyout: Rc::new(RefCell::new(flyout::Flyout::new(this.clone()))),
            page: RefCell::default(),
            overlay: RefCell::new(None),
            overlay_settings: Cell::default(),
            tip: RefCell::new(None),
            alert,
            hub: RefCell::new(None),
            this: this.clone(),
        });
        let hub = Hub::open(&inner)?;
        // Both run on the sampling thread, so they only wake this one.
        let waker = hub.waker();
        inner.monitor.set_notifier({
            let waker = waker.clone();
            move || waker.wake()
        });
        let slot = inner.alert.clone();
        inner.monitor.set_alert_handler(move |incident| {
            *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(incident.clone());
            waker.wake();
        });
        *inner.hub.borrow_mut() = Some(hub);
        inner.apply();
        FOLLOWED.set(inner.this.clone());
        let this = inner.this.clone();
        defer(move || {
            if let Some(inner) = this.upgrade() {
                inner.live.set(true);
                inner.show_values();
            }
        });
        Ok(Self(inner))
    }

    pub fn monitor(&self) -> &Arc<Monitor> {
        &self.0.monitor
    }

    /// Takes over settings that changed elsewhere, for example in `config.json`. Does not save them.
    pub fn apply_config(&self, config: &PerformanceMonitorConfig) {
        self.0.set_config(config.clone());
    }

    /// The page for the main window. Only one can be live at a time.
    pub fn page(&self) -> MonitorPage {
        MonitorPage::new(&self.0)
    }

    /// Opens the panel near this area of the screen, or at the tray.
    pub fn show_flyout(&self, near: Option<RECT>) {
        self.0.show_flyout(near);
    }

    /// The same, but closes the panel when it is open. For clicks on the tray icon.
    pub fn toggle_flyout(&self, near: Option<RECT>) {
        flyout::toggle(&self.0, near);
    }

    /// A pinned panel stays open when another window gets the focus. Closing it ends that.
    pub fn pin_flyout(&self, pinned: bool) {
        self.0.flyout.borrow_mut().pinned = pinned;
    }

    pub fn hide_flyout(&self) {
        flyout::close(&self.0);
    }

    pub fn is_flyout_open(&self) -> bool {
        self.0.flyout.borrow().is_open()
    }

    pub fn toggle_overlay(&self) {
        self.0.set_overlay(!self.is_overlay_on());
    }

    pub fn is_overlay_on(&self) -> bool {
        self.0.overlay.borrow().is_some()
    }

    pub fn set_overlay_settings(&self, settings: OverlaySettings) {
        self.0.overlay_settings.set(settings);
    }

    /// Where the shell reports frames, IPC times and the start-up time.
    pub fn telemetry(&self) -> Telemetry {
        self.0.telemetry.clone()
    }

    /// The theme or the language changed.
    pub fn restyle(&self) {
        self.0.restyle();
    }

    /// Explorer started again. The monitor hears this itself too; calling it twice does no harm.
    pub fn taskbar_created(&self) {
        self.0.taskbar_created();
    }

    /// The monitor follows sleep, lock and display state itself. This is for other reasons to pause.
    pub fn set_paused(&self, reason: PauseReason, paused: bool) {
        self.0.monitor.set_paused(reason, paused);
    }

    /// Where the strips are on the screen. For diagnostics.
    pub fn strips(&self) -> Vec<RECT> {
        self.0.strips.borrow().iter().map(|s| s.window.bounds()).collect()
    }
}

impl Drop for MonitorUi {
    fn drop(&mut self) {
        let inner = &self.0;
        inner.monitor.set_notifier(|| {});
        inner.monitor.set_alert_handler(|_| {});
        flyout::close(inner);
        inner.set_overlay(false);
        inner.live.set(false);
        inner.follower.borrow_mut().take();
        inner.close_strips();
        let hub = inner.hub.borrow_mut().take();
        if let Some(hub) = hub {
            // SAFETY: the window registered itself in `Hub::open`.
            let _ = unsafe { WTSUnRegisterSessionNotification(hub.hwnd()) };
            hub.close();
        }
    }
}

impl Inner {
    pub fn config(&self) -> Rc<PerformanceMonitorConfig> {
        self.config.borrow().clone()
    }

    pub fn snapshot(&self) -> Option<Rc<Snapshot>> {
        self.snapshot.borrow().clone()
    }

    pub fn recent(&self) -> Vec<HistoryPoint> {
        let mut points = vec![HistoryPoint::default(); SPARK];
        let count = self.monitor.copy_recent(&mut points);
        points.truncate(count);
        points
    }

    pub fn overlay(&self) -> Option<(Window, Rc<RefCell<overlay::Overlay>>)> {
        self.overlay.borrow().clone()
    }

    pub fn show_flyout(&self, near: Option<RECT>) {
        if let Some(inner) = self.this.upgrade() {
            let near = near.or_else(|| self.strips.borrow().first().map(|s| s.window.bounds()));
            flyout::show(&inner, near);
        }
    }

    pub fn set_overlay(&self, on: bool) {
        if on == self.overlay.borrow().is_some() {
            return;
        }
        if on {
            let opened =
                self.this.upgrade().and_then(|inner| overlay::Overlay::open(&inner, self.overlay_settings.get()));
            *self.overlay.borrow_mut() = opened;
        } else {
            let open = self.overlay.borrow_mut().take();
            if let Some((window, _)) = open {
                window.close();
            }
        }
        if self.overlay.borrow().is_none() {
            self.telemetry.set_on(false);
        }
    }

    pub fn save_overlay(&self, settings: OverlaySettings) {
        self.overlay_settings.set(settings);
        (self.host.save_overlay)(&settings);
    }

    /// A change by the user: apply and save it.
    pub fn change(&self, edit: impl FnOnce(&mut PerformanceMonitorConfig)) {
        let mut config = (*self.config()).clone();
        edit(&mut config);
        self.set_config(config);
        (self.host.save_config)(&self.config());
    }

    fn set_config(&self, config: PerformanceMonitorConfig) {
        self.monitor.set_config(config);
        let new = Rc::new(self.monitor.config());
        let old = self.config.replace(new.clone());
        if let Some(page) = self.page.borrow().upgrade()
            && let Ok(mut page) = page.try_borrow_mut()
        {
            page.config_changed(&new, (self.host.autostart)());
        }
        if (old.enabled, old.placement_mode, old.show_on_secondary_taskbars)
            != (new.enabled, new.placement_mode, new.show_on_secondary_taskbars)
        {
            self.close_strips();
        }
        self.apply();
    }

    fn apply(&self) {
        let config = self.config();
        if config.enabled {
            // Without the monitor the strip shows "--", which tells more than no strip.
            let _ = self.monitor.start();
        } else {
            self.monitor.stop();
            *self.snapshot.borrow_mut() = None;
            if let Some(inner) = self.this.upgrade() {
                flyout::close(&inner);
            }
        }
        for strip in self.strips.borrow_mut().iter_mut() {
            strip.width = 0.0;
            strip.view.borrow_mut().movable = config.placement_mode == TaskbarPlacementMode::FloatingDocked;
        }
        self.show_values();
    }

    /// New values, or a new alert, from the sampling thread.
    fn sampled(&self) {
        *self.snapshot.borrow_mut() = self.monitor.latest().filter(|_| self.config.borrow().enabled).map(Rc::new);
        self.show_values();
        let flyout = {
            let mut flyout = self.flyout.borrow_mut();
            flyout.update();
            flyout.window()
        };
        if let Some(window) = flyout {
            window.refresh();
        }
        if let Some(page) = self.page.borrow().upgrade()
            && let Ok(page) = page.try_borrow()
            && let Some(waker) = page.waker()
        {
            waker.wake();
        }
        let alert = self.alert.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(incident) = alert {
            let mut text = tf!("PerfDefAlertBodyFmt", incident.peak_cpu_percent, incident.duration_seconds);
            let tools: Vec<&str> = incident.correlated_dev_processes.iter().take(3).map(String::as_str).collect();
            if !tools.is_empty() {
                text.push(' ');
                text.push_str(&tf!("PerfDefAlertDevFmt", tools.join(", ")));
            }
            (self.host.notify)(t("PerfDefAlertTitle"), &text);
        }
        (self.host.sampled)();
    }

    fn show_values(&self) {
        self.show_tip();
        self.keep_strips();
        let config = self.config();
        let strips = self.strips.borrow();
        if strips.is_empty() {
            return;
        }
        let snapshot = self.snapshot();
        let recent = if config.display_mode == TaskbarDisplayMode::Graph { self.recent() } else { Vec::new() };
        let light = strip::is_light(&config, self.taskbar_is_light.get());
        let seamless = is_seamless(&config);
        for strip in strips.iter() {
            let content = Content::new(&config, snapshot.as_deref(), &recent, light, seamless);
            // While the strip is being dragged or drawn, the next sample is early enough.
            let Ok(mut view) = strip.view.try_borrow_mut() else { continue };
            if view.content != content {
                view.content = content;
                drop(view);
                strip.window.refresh();
            }
        }
    }

    fn show_tip(&self) {
        let config = self.config();
        let snapshot = self.snapshot.borrow();
        let text = match &*snapshot {
            Some(s) if config.enabled && config.placement_mode == TaskbarPlacementMode::TrayOnly => {
                let defender = s.defender.map_or(texts::MISSING.into(), |d| format!("{:.1}%", d.cpu_percent));
                let part = |kind: PerfMetricKind, value: f64| format!("{} {value:.0}%", kind.code());
                Some(format!(
                    "{} | {} | DEF {defender}",
                    part(PerfMetricKind::Cpu, s.cpu_percent),
                    part(PerfMetricKind::Ram, s.ram_percent)
                ))
            }
            _ => None,
        };
        drop(snapshot);
        if *self.tip.borrow() != text {
            (self.host.tray_tip)(text.as_deref());
            *self.tip.borrow_mut() = text;
        }
    }

    // --- Strips -----------------------------------------------------------------------------------------------

    fn close_strips(&self) {
        let strips = std::mem::take(&mut *self.strips.borrow_mut());
        for strip in strips {
            strip.window.close();
        }
    }

    /// Opens missing strips, drops those whose taskbar is gone, and follows changes of the taskbar. Runs with every
    /// sample and when Windows tells about a change: a few window queries, some microseconds.
    fn keep_strips(&self) {
        if !self.live.get() {
            return;
        }
        let config = self.config();
        let mut wanted: Vec<(Option<HWND>, bool)> = Vec::new();
        if config.enabled && config.placement_mode != TaskbarPlacementMode::TrayOnly {
            let bar = taskbar::primary();
            if bar.is_some() || config.placement_mode == TaskbarPlacementMode::FloatingDocked {
                wanted.push((bar, true));
            }
            if config.show_on_secondary_taskbars {
                wanted.extend(taskbar::secondary().into_iter().map(|bar| (Some(bar), false)));
            }
        }
        let gone: Vec<Strip> = {
            let mut strips = self.strips.borrow_mut();
            strips.extract_if(.., |s| !s.window.is_open() || !wanted.contains(&(s.bar, s.primary))).collect()
        };
        gone.iter().for_each(|s| s.window.close());
        for (bar, primary) in wanted {
            let exists = self.strips.borrow().iter().any(|s| s.bar == bar && s.primary == primary);
            if !exists && let Some(strip) = self.open_strip(&config, bar, primary) {
                let mut strips = self.strips.borrow_mut();
                let at = if primary { 0 } else { strips.len() };
                strips.insert(at, strip);
            }
        }
        for strip in self.strips.borrow_mut().iter_mut() {
            // One that the user dragged elsewhere has nothing to do with the taskbar.
            let bar = strip.bar.filter(|_| !strip.primary || dragged_to(&config).is_none());
            let hidden = bar.is_some_and(taskbar::is_away) || taskbar::is_covered(strip.window.hwnd());
            if !hidden {
                // Not to the place of a taskbar that slides away.
                self.place_strip(&config, strip);
            }
            if hidden == strip.window.is_visible() {
                if hidden { strip.window.hide() } else { strip.window.show() }
            }
            if let Some(bar) = bar.filter(|_| !hidden) {
                taskbar::keep_above(strip.window.hwnd(), bar);
            }
        }
        let bar = self.strips.borrow().iter().find_map(|s| s.bar);
        let mut follower = self.follower.borrow_mut();
        if self.strips.borrow().is_empty() {
            *follower = None;
        } else if follower.as_ref().is_none_or(|f| f.bar != bar) {
            *follower = Some(taskbar::Follower::new(bar, Some(windows_changed)));
        }
    }

    /// Something in front of or on the taskbar has changed.
    fn follow(&self) {
        if self.live.get() && !self.following.replace(true) {
            let this = self.this.clone();
            defer(move || {
                if let Some(inner) = this.upgrade() {
                    inner.following.set(false);
                    inner.keep_strips();
                }
            });
        }
    }

    fn open_strip(&self, config: &PerformanceMonitorConfig, bar: Option<HWND>, primary: bool) -> Option<Strip> {
        let floating = config.placement_mode == TaskbarPlacementMode::FloatingDocked;
        let light = strip::is_light(config, self.taskbar_is_light.get());
        let this = self.this.clone();
        let events: Rc<dyn Fn(StripEvent)> = Rc::new(move |event| {
            let this = this.clone();
            // Not while the strip is drawn: these open windows.
            defer(move || {
                if let Some(inner) = this.upgrade() {
                    inner.strip_event(event);
                }
            });
        });
        let content = Content::new(config, self.snapshot().as_deref(), &self.recent(), light, is_seamless(config));
        let view = Rc::new(RefCell::new(StripView::new(content, floating && primary, events)));
        let at = bar.and_then(taskbar::bounds).unwrap_or_default();
        let options = WindowOptions {
            title: "MinimalAD".into(),
            kind: Kind::Overlay,
            size: Size { w: 200.0, h: 36.0 },
            place: Place::At(at.left, at.top),
            topmost: true,
            software: true,
            no_activate: true,
            show: false,
            ..Default::default()
        };
        let window = Window::open(options, view.clone()).ok()?;
        // `keep_strips` places and shows it.
        Some(Strip { bar, primary, window, view, width: 0.0, placed: None })
    }

    fn place_strip(&self, config: &PerformanceMonitorConfig, strip: &mut Strip) {
        if strip.width == 0.0 {
            let Ok(view) = strip.view.try_borrow() else { return };
            let light = view.content.light;
            strip.width = Content::new(config, None, &[], light, is_seamless(config)).width(&window::text_engine());
        }
        let hwnd = strip.window.hwnd();
        let dragged = dragged_to(config).filter(|_| strip.primary);
        // A window that was dragged to another monitor has the scale of that one.
        let dpi = if dragged.is_some() { taskbar::dpi(hwnd) } else { taskbar::dpi(strip.bar.unwrap_or(hwnd)) };
        let bar = strip.bar.and_then(taskbar::bounds).unwrap_or_else(|| {
            let (_, work, dpi) = window::monitor_at((0, 0));
            RECT { top: work.bottom - (48.0 * dpi / 96.0) as i32, ..work }
        });
        let mut geometry = taskbar::Geometry {
            bar,
            notification_area: strip.bar.filter(|_| strip.primary).and_then(taskbar::notification_area),
            obstacle: None,
            reserve: false,
            primary: strip.primary,
            scale: dpi as f32 / 96.0,
            width: strip.width,
        };
        if strip.primary
            && self.widgets_on_the_right.get()
            && let (Some(bar), Some(hub)) = (strip.bar, &*self.hub.borrow())
        {
            let mut probe = self.probe.borrow_mut();
            probe.refresh(bar, &hub.waker());
            geometry.obstacle = probe.result().flatten();
            geometry.reserve = probe.result().is_none();
        }
        let mut r = geometry.strip();
        if let Some((x, y)) = dragged {
            let (w, h) = (r.right - r.left, r.bottom - r.top);
            let (x, y) = taskbar::keep_on_screen(x, y, w, h);
            r = RECT { left: x, top: y, right: x + w, bottom: y + h };
        }
        if strip.placed != Some((r, dpi)) {
            strip.placed = Some((r, dpi));
            let changed = (strip.window.scale() * 96.0).round() as u32 != dpi;
            taskbar::place(hwnd, r, dpi, changed);
        }
    }

    fn strip_event(&self, event: StripEvent) {
        match event {
            StripEvent::Open(at) => {
                if let Some(inner) = self.this.upgrade() {
                    flyout::toggle(&inner, Some(at));
                }
            }
            StripEvent::Moved(x, y) => self.change(|c| (c.floating_x, c.floating_y) = (Some(x), Some(y))),
            StripEvent::Menu(x, y) => self.show_menu((x, y)),
        }
    }

    fn show_menu(&self, at: (i32, i32)) {
        let Some(owner) = self.hub.borrow().as_ref().map(Window::hwnd) else { return };
        let config = self.config();
        let mode = |id, key, mode| NativeItem::new(id, t(key)).checked(config.display_mode == mode);
        let place = |id, key, place| NativeItem::new(id, t(key)).checked(config.placement_mode == place);
        let mut items = vec![
            NativeItem::new(1, t("PerfMenuOpenDetail")).default_item(),
            NativeItem::Separator,
            mode(10, "PerfModeCompact", TaskbarDisplayMode::Compact),
            mode(11, "PerfModeStandard", TaskbarDisplayMode::Standard),
            mode(12, "PerfModeGraph", TaskbarDisplayMode::Graph),
            NativeItem::Separator,
            place(20, "PerfPlaceEmbedded", TaskbarPlacementMode::TaskbarEmbedded),
            place(21, "PerfPlaceFloating", TaskbarPlacementMode::FloatingDocked),
            place(22, "PerfPlaceTrayOnly", TaskbarPlacementMode::TrayOnly),
        ];
        if config.placement_mode == TaskbarPlacementMode::FloatingDocked {
            items.push(NativeItem::new(23, t("PerfMenuResetPos")).enabled(config.floating_x.is_some()));
        }
        items.extend([
            NativeItem::Separator,
            NativeItem::new(2, t("PerfMenuTaskMgr")),
            NativeItem::new(3, t("PerfMenuSettings")),
            NativeItem::new(4, t("TrayOpen")),
        ]);
        match native_menu(owner, at, &items) {
            Some(1) => self.show_flyout(None),
            Some(2) => flyout::open_task_manager(),
            Some(3) => (self.host.open_settings)(),
            Some(4) => (self.host.open_main)(),
            Some(10) => self.change(|c| c.display_mode = TaskbarDisplayMode::Compact),
            Some(11) => self.change(|c| c.display_mode = TaskbarDisplayMode::Standard),
            Some(12) => self.change(|c| c.display_mode = TaskbarDisplayMode::Graph),
            Some(20) => self.change(|c| c.placement_mode = TaskbarPlacementMode::TaskbarEmbedded),
            Some(21) => self.change(|c| c.placement_mode = TaskbarPlacementMode::FloatingDocked),
            Some(22) => self.change(|c| c.placement_mode = TaskbarPlacementMode::TrayOnly),
            Some(23) => self.change(|c| (c.floating_x, c.floating_y) = (None, None)),
            _ => {}
        }
    }

    // --- Windows ----------------------------------------------------------------------------------------------

    fn taskbar_created(&self) {
        self.close_strips();
        self.environment_changed();
    }

    /// Displays, the taskbar settings or the Windows theme changed.
    fn environment_changed(&self) {
        self.taskbar_is_light.set(taskbar::is_light());
        self.widgets_on_the_right.set(taskbar::widgets_are_on_the_right());
        self.probe.borrow_mut().forget();
        for strip in self.strips.borrow_mut().iter_mut() {
            strip.placed = None;
        }
        self.show_values();
    }

    fn restyle(&self) {
        let mut windows: Vec<Window> = self.strips.borrow().iter().map(|s| s.window.clone()).collect();
        windows.extend(self.flyout.borrow().window());
        windows.extend(self.overlay().map(|o| o.0));
        for window in windows {
            window.restyle();
        }
    }
}

/// GUID_CONSOLE_DISPLAY_STATE: 0 off, 1 on, 2 dimmed.
const DISPLAY_STATE: GUID = GUID::from_u128(0x6FE69556_704A_47A0_8F24_C28D936FDA47);
const SESSION_LOCK: usize = 7;
const SESSION_UNLOCK: usize = 8;

struct Hub {
    inner: Weak<Inner>,
    taskbar_created: u32,
}

impl Hub {
    fn open(inner: &Rc<Inner>) -> Result<Window> {
        // SAFETY: the name is a static string.
        let taskbar_created = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) };
        let options = WindowOptions {
            title: "MinimalAD.Monitor".into(),
            kind: Kind::Overlay,
            size: Size { w: 1.0, h: 1.0 },
            place: Place::At(0, 0),
            software: true,
            show: false,
            ..Default::default()
        };
        let window =
            Window::open(options, Rc::new(RefCell::new(Hub { inner: Rc::downgrade(inner), taskbar_created })))?;
        let hwnd = window.hwnd();
        // SAFETY: registrations for an own window. Windows ends the power one with the window.
        unsafe {
            // An elevated window would not get the message from Explorer otherwise.
            let _ = ChangeWindowMessageFilterEx(hwnd, taskbar_created, MSGFLT_ALLOW, None);
            let _ = RegisterPowerSettingNotification(HANDLE(hwnd.0), &DISPLAY_STATE, DEVICE_NOTIFY_WINDOW_HANDLE);
            let _ = WTSRegisterSessionNotification(hwnd, NOTIFY_FOR_THIS_SESSION);
        }
        Ok(window)
    }

    fn later(&self, action: impl FnOnce(&Inner) + 'static) {
        let inner = self.inner.clone();
        defer(move || {
            if let Some(inner) = inner.upgrade() {
                action(&inner);
            }
        });
    }
}

impl View for Hub {
    fn ui(&mut self, _: &mut Ui<'_>) {}

    fn wake(&mut self) {
        self.later(Inner::sampled);
    }

    fn close(&mut self, _: &Window) -> bool {
        false
    }

    fn message(&mut self, _: &Window, message: u32, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
        let pause = |reason, paused| {
            if let Some(inner) = self.inner.upgrade() {
                inner.monitor.set_paused(reason, paused);
            }
        };
        match message {
            _ if message == self.taskbar_created => self.later(Inner::taskbar_created),
            WM_DISPLAYCHANGE | WM_SETTINGCHANGE => self.later(Inner::environment_changed),
            WM_WTSSESSION_CHANGE => match wparam.0 {
                SESSION_LOCK => pause(PauseReason::SessionLocked, true),
                SESSION_UNLOCK => pause(PauseReason::SessionLocked, false),
                _ => {}
            },
            WM_POWERBROADCAST => match wparam.0 as u32 {
                PBT_APMSUSPEND => pause(PauseReason::Suspended, true),
                PBT_APMRESUMEAUTOMATIC | PBT_APMRESUMESUSPEND => pause(PauseReason::Suspended, false),
                PBT_POWERSETTINGCHANGE if lparam.0 != 0 => {
                    // SAFETY: for this event lparam points to the structure, and the display state is a u32.
                    let state = unsafe {
                        let setting = lparam.0 as *const POWERBROADCAST_SETTING;
                        ((*setting).PowerSetting == DISPLAY_STATE && (*setting).DataLength >= 4)
                            .then(|| (&raw const (*setting).Data).cast::<u32>().read_unaligned())
                    };
                    if let Some(state) = state {
                        pause(PauseReason::DisplayOff, state == 0);
                    }
                }
                _ => {}
            },
            _ => {}
        }
        None
    }
}
