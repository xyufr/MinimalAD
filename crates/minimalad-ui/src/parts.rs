//! The features around the main window, and how they start each other.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::time::Duration;

use minimalad_core::i18n::t;
use minimalad_toolkit::window::{self, Page};
use minimalad_toolkit::{Prompt, PromptKind, defer};
use minimalad_view_capture::{CaptureHooks, CaptureKind, CaptureUi, ScreenshotPageHost, on_hotkey_recording};
use minimalad_view_monitor::{MonitorHost, MonitorUi};
use minimalad_view_recording::{PageHost, RecordingHooks, RecordingPage, RecordingUi};
use minimalad_view_security::{Antivirus, AntivirusPage};
use minimalad_view_tools::{CleanupPage, DiskUsagePage, StartupPage};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Input::KeyboardAndMouse::{HOT_KEY_MODIFIERS, MOD_NOREPEAT, RegisterHotKey, UnregisterHotKey};

use crate::about::AboutPage;
use crate::app::{App, Change};
use crate::hosts::{self, SecurityHost};
use crate::overview::{Overview, OverviewActions};
use crate::settings::{SettingsActions, SettingsPage};
use crate::shell::{PageId, Shell};
use crate::tray::TrayIcon;

const OVERLAY_HOTKEY: i32 = 0x4D41;
/// Time for a menu or the main window to disappear, or they would still be in the picture.
const FADE: Duration = Duration::from_millis(250);

pub struct Parts {
    app: Rc<App>,
    this: Weak<Self>,
    shell: RefCell<Weak<RefCell<Shell>>>,
    tray: RefCell<Option<Rc<TrayIcon>>>,
    monitor: RefCell<Option<MonitorUi>>,
    recording: Rc<RecordingUi>,
    capture: RefCell<Option<Rc<CaptureUi>>>,
    antivirus: Rc<Antivirus>,
    is_exiting: Cell<bool>,
}

impl Parts {
    pub fn new(app: Rc<App>) -> Rc<Self> {
        Rc::new_cyclic(|this: &Weak<Self>| {
            let (for_change, for_notice) = (app.clone(), this.clone());
            let recording = RecordingUi::new(RecordingHooks {
                changed: Box::new(move || for_change.refresh_window()),
                notify: Box::new(move |text, warning| {
                    if let Some(parts) = for_notice.upgrade() {
                        parts.notify("MinimalAD", text, warning);
                    }
                }),
            });
            Self {
                antivirus: Antivirus::new(Rc::new(SecurityHost(app.clone()))),
                capture: RefCell::default(),
                app,
                this: this.clone(),
                shell: RefCell::default(),
                tray: RefCell::default(),
                monitor: RefCell::default(),
                recording,
                is_exiting: Cell::new(false),
            }
        })
    }

    /// Shows the tray icon and the taskbar strip.
    pub fn start(self: &Rc<Self>, shell: &Rc<RefCell<Shell>>) -> windows::core::Result<()> {
        *self.shell.borrow_mut() = Rc::downgrade(shell);
        *self.tray.borrow_mut() = Some(TrayIcon::new(self.app.clone(), self)?);

        let monitor = MonitorUi::new(self.app.monitor.clone(), self.monitor_host())?;
        monitor.set_overlay_settings(self.app.prefs.overlay());
        *self.app.counters.borrow_mut() = Some(monitor.telemetry());
        *self.monitor.borrow_mut() = Some(monitor);

        self.start_capture()?;
        self.register_overlay_hotkey();

        let this = self.this.clone();
        self.app.listen(move |change| {
            if let Some(parts) = this.upgrade() {
                parts.changed(change);
            }
        });
        Ok(())
    }

    /// Registers the shortcuts for screenshots and recordings.
    fn start_capture(&self) -> windows::core::Result<()> {
        let (for_notice, for_record) = (self.this.clone(), self.this.clone());
        let capture = CaptureUi::new(CaptureHooks {
            notify: Box::new(move |text| {
                if let Some(parts) = for_notice.upgrade() {
                    parts.notify("MinimalAD", text, true);
                }
            }),
            record: Box::new(move || {
                if let Some(parts) = for_record.upgrade() {
                    parts.record_after(Duration::ZERO, false);
                }
            }),
        })?;
        *self.capture.borrow_mut() = Some(capture);

        // While the user chooses a shortcut, the present one must reach the field.
        let this = self.this.clone();
        on_hotkey_recording(move |recording| {
            if let Some(parts) = this.upgrade() {
                if recording {
                    parts.release_overlay_hotkey();
                } else {
                    parts.register_overlay_hotkey();
                }
            }
        });
        Ok(())
    }

    /// Tells the user about shortcuts that another program uses.
    pub fn report_hotkeys(&self) {
        if let Some(capture) = &*self.capture.borrow() {
            capture.report_hotkeys();
        }
    }

    fn release_overlay_hotkey(&self) {
        if let Some(hwnd) = self.main_hwnd() {
            // SAFETY: the window belongs to this thread. This fails harmlessly when there was no shortcut.
            let _ = unsafe { UnregisterHotKey(Some(hwnd), OVERLAY_HOTKEY) };
        }
    }

    fn main_hwnd(&self) -> Option<HWND> {
        self.app.window.borrow().as_ref().map(|w| w.hwnd())
    }

    /// Registers the shortcut of the developer overlay. False when another program uses it.
    pub fn register_overlay_hotkey(&self) -> bool {
        let Some(hwnd) = self.main_hwnd() else { return false };
        self.release_overlay_hotkey();
        let Some(hotkey) = self.app.prefs.overlay_hotkey() else { return true };
        let modifiers = HOT_KEY_MODIFIERS(hotkey.modifiers) | MOD_NOREPEAT;
        // SAFETY: the window belongs to this thread.
        unsafe { RegisterHotKey(Some(hwnd), OVERLAY_HOTKEY, modifiers, u32::from(hotkey.key)) }.is_ok()
    }

    /// A shortcut that belongs to the main window was pressed.
    pub fn hotkey(&self, id: usize) {
        if id == OVERLAY_HOTKEY as usize {
            let this = self.this.clone();
            defer(move || {
                if let Some(parts) = this.upgrade() {
                    parts.toggle_overlay();
                }
            });
        }
    }

    fn changed(&self, change: Change) {
        match change {
            Change::Monitor => {
                let config = self.app.config.borrow().performance_monitor.clone();
                if let Some(monitor) = &*self.monitor.borrow() {
                    monitor.apply_config(&config);
                }
            }
            Change::Theme | Change::Language => {
                if let Some(monitor) = &*self.monitor.borrow() {
                    monitor.restyle();
                }
                self.recording.restyle();
                if let Some(capture) = &*self.capture.borrow() {
                    capture.restyle();
                }
            }
            Change::Telemetry => {}
        }
    }

    fn monitor_host(&self) -> MonitorHost {
        let app = || self.app.clone();
        let this = || self.this.clone();
        MonitorHost {
            save_config: {
                let app = app();
                Rc::new(move |config| app.save_monitor_config(config.clone()))
            },
            open_settings: {
                let app = app();
                Rc::new(move || app.show_page(PageId::Performance))
            },
            open_main: {
                let app = app();
                Rc::new(move || app.show_window())
            },
            tray_tip: {
                let this = this();
                Rc::new(move |text| {
                    if let Some(parts) = this.upgrade()
                        && let Some(tray) = &*parts.tray.borrow()
                    {
                        tray.set_summary(text.map(Into::into));
                    }
                })
            },
            notify: {
                let this = this();
                Rc::new(move |title, text| {
                    if let Some(parts) = this.upgrade() {
                        parts.notify(title, text, true);
                    }
                })
            },
            autostart: {
                let app = app();
                Rc::new(move || app.is_autostart_on())
            },
            set_autostart: {
                let app = app();
                Rc::new(move |on| app.set_autostart(on))
            },
            save_overlay: {
                let app = app();
                Rc::new(move |settings| app.prefs.set_overlay(settings))
            },
            sampled: {
                let app = app();
                Rc::new(move || app.sampled())
            },
        }
    }

    pub fn tray_window(&self) -> Option<HWND> {
        self.tray.borrow().as_ref().map(|t| t.hwnd())
    }

    pub fn notify(&self, title: &str, text: &str, warning: bool) {
        if let Some(tray) = &*self.tray.borrow() {
            tray.notify(title, text, warning);
        }
    }

    pub fn make_page(self: &Rc<Self>, page: PageId) -> Box<dyn Page> {
        let app = self.app.clone();
        // Views call these while they are drawn. Windows may only open afterwards.
        let later = |f: fn(&Parts)| -> Rc<dyn Fn()> {
            let this = self.this.clone();
            Rc::new(move || {
                let this = this.clone();
                defer(move || {
                    if let Some(parts) = this.upgrade() {
                        f(&parts);
                    }
                });
            })
        };
        match page {
            PageId::Overview => Box::new(Overview::new(
                app,
                OverviewActions {
                    scan_downloads: later(Self::scan_downloads),
                    open_performance: later(Self::open_performance),
                },
            )),
            PageId::Performance if self.monitor.borrow().is_some() => {
                let monitor = self.monitor.borrow();
                Box::new(monitor.as_ref().expect("checked above").page())
            }
            PageId::Antivirus => Box::new(AntivirusPage::new(self.antivirus.clone())),
            PageId::DiskUsage => Box::new(DiskUsagePage::new(hosts::tools(&app))),
            PageId::Cleanup => Box::new(CleanupPage::new(hosts::tools(&app))),
            PageId::Startup => Box::new(StartupPage::new(hosts::tools(&app))),
            PageId::Screenshot => {
                let this = self.this.clone();
                let capture = Rc::new(move |kind| {
                    if let Some(parts) = this.upgrade() {
                        parts.take_screenshot(kind, true);
                    }
                });
                let page = self.capture.borrow().as_ref().and_then(|c| c.page(ScreenshotPageHost { capture }));
                match page {
                    Some(page) => Box::new(page),
                    None => Box::new(AboutPage::new(app)),
                }
            }
            PageId::Recording => {
                let this = self.this.clone();
                let host = PageHost {
                    toggle: later(|parts| parts.record(true)),
                    shortcut: Rc::new(move || this.upgrade().and_then(|p| p.hotkey_texts().1)),
                    open_shortcuts: later(|parts| parts.app.show_page(PageId::Screenshot)),
                };
                Box::new(RecordingPage::new(self.recording.clone(), host))
            }
            PageId::Settings => {
                let this = self.this.clone();
                let shown = move || {
                    this.upgrade().is_some_and(|p| p.monitor.borrow().as_ref().is_some_and(MonitorUi::is_overlay_on))
                };
                Box::new(SettingsPage::new(
                    app,
                    SettingsActions {
                        overlay_shown: Rc::new(shown),
                        toggle_overlay: later(Self::toggle_overlay),
                        overlay_hotkey_changed: later(|parts| {
                            if !parts.register_overlay_hotkey() {
                                parts.app.prefs.set_overlay_hotkey(None);
                                parts.app.warn(t("ShellHotkeyInUse"));
                            }
                        }),
                        check_updates_now: later(Self::check_updates),
                    },
                ))
            }
            _ => Box::new(AboutPage::new(app)),
        }
    }

    /// Shortcuts of the screenshot and of the recording, while they work.
    pub fn hotkey_texts(&self) -> (Option<String>, Option<String>) {
        self.capture.borrow().as_ref().map_or((None, None), |c| c.hotkey_texts())
    }

    pub fn is_recording(&self) -> bool {
        self.recording.is_recording()
    }

    /// Work that ending the program would cut off.
    pub fn is_busy(&self) -> bool {
        self.recording.is_active() || self.antivirus.is_scanning() || self.is_page_busy()
    }

    fn is_page_busy(&self) -> bool {
        let shell = self.shell.borrow().upgrade();
        shell.is_some_and(|s| s.try_borrow().is_ok_and(|s| s.is_busy()))
    }

    pub fn taskbar_created(&self) {
        if let Some(monitor) = &*self.monitor.borrow() {
            monitor.taskbar_created();
        }
    }

    pub fn open_performance(&self) {
        if let Some(monitor) = &*self.monitor.borrow() {
            monitor.show_flyout(None);
        }
    }

    /// For the command line. Windows may not give the focus to a program that was just started, and without the focus the
    /// panel would close at once.
    pub fn keep_performance_open(&self) {
        self.open_performance();
        if let Some(monitor) = &*self.monitor.borrow() {
            monitor.pin_flyout(true);
        }
    }

    pub fn screenshot(&self, from_window: bool) {
        self.take_screenshot(CaptureKind::Area, from_window);
    }

    fn take_screenshot(&self, kind: CaptureKind, from_window: bool) {
        let Some(capture) = self.capture.borrow().clone() else { return };
        let window = self.app.window.borrow().clone();
        let hides = from_window && !capture.is_active();
        if hides && let Some(window) = window {
            window.hide();
        }
        let app = self.app.clone();
        capture.start(kind, FADE, move || {
            if hides {
                app.show_window();
            }
        });
    }

    /// Takes the next step: choose the area, start, or stop. At the end the video is shown in its folder.
    pub fn record(&self, from_window: bool) {
        self.record_after(FADE, from_window);
    }

    fn record_after(&self, delay: Duration, from_window: bool) {
        let window = self.app.window.borrow().clone();
        let hides = from_window && !self.recording.is_active();
        let this = self.this.clone();
        let started = self.recording.toggle(delay, move |video: Option<PathBuf>| {
            let Some(parts) = this.upgrade() else { return };
            if hides {
                parts.app.show_window();
            }
            if let Some(video) = video {
                minimalad_win32::shell::show_in_explorer(&video);
            }
        });
        if started
            && hides
            && let Some(window) = window
        {
            window.hide();
        }
    }

    pub fn scan_downloads(&self) {
        self.antivirus.scan_downloads();
    }

    pub fn toggle_overlay(&self) {
        if let Some(monitor) = &*self.monitor.borrow() {
            monitor.toggle_overlay();
        }
        self.app.refresh_window();
    }

    pub fn check_updates(&self) {
        let updates = self.app.updates.borrow().clone();
        if let Some(updates) = updates {
            updates.check_in_background(true);
        }
    }

    /// Windows signs out or shuts down: without its end the video could not be played.
    pub fn session_ends(&self) {
        self.recording.finish();
    }

    /// The user wants to end the program. A recording is completed; other work is only cut off after a question.
    pub fn ask_to_exit(&self) {
        if !self.is_page_busy() && !self.antivirus.is_scanning() {
            return self.exit();
        }
        let this = self.this.clone();
        let prompt = Prompt {
            kind: PromptKind::Warning,
            title: t("TrayExit").into(),
            text: t("ShellExitBusy").into(),
            buttons: vec![t("TrayExit").into(), t("ShellKeepRunning").into()],
            destructive: true,
        };
        self.app.ask(prompt, move || {
            if let Some(parts) = this.upgrade() {
                parts.exit();
            }
        });
    }

    pub fn exit(&self) {
        if self.is_exiting.replace(true) {
            return;
        }
        if !self.recording.finish() {
            self.notify("MinimalAD", t("ShellRecordingIncomplete"), true);
        }
        self.antivirus.cancel();
        if let Some(monitor) = &*self.monitor.borrow() {
            monitor.hide_flyout();
        }
        window::quit(0);
    }

    /// After the message loop: closes what is left while the thread can still do it.
    pub fn end(&self) {
        if let Some(capture) = self.capture.borrow_mut().take() {
            capture.close_all();
        }
        self.monitor.borrow_mut().take();
        self.tray.borrow_mut().take();
    }
}
