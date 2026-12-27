//! What all windows of the program share: the connection to the service, the monitor, the settings and the tray icon.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use minimalad_antivirus::defender::{self, DefenderActionOutcome, DefenderActionResult, DefenderOptimizationState};
use minimalad_antivirus::models::ServiceTelemetrySnapshot;
use minimalad_core::config::{MinimalAdConfig, PerformanceMonitorConfig};
use minimalad_core::i18n::{self, Language, t};
use minimalad_core::{paths, tf};
use minimalad_ipc::MinimalAdClient;
use minimalad_performance::Monitor;
use minimalad_startup::{Autostart, StartupSwitchResult};
use minimalad_toolkit::executor::Running;
use minimalad_toolkit::{Prompt, PromptKind, Theme, UiHandle, Window, defer, theme};
use minimalad_view_monitor::Telemetry;
use minimalad_view_setup::Updates;

use crate::prefs::Prefs;
use crate::shell::PageId;

pub struct App {
    pub client: Arc<MinimalAdClient>,
    pub monitor: Arc<Monitor>,
    pub prefs: Prefs,
    pub config: RefCell<MinimalAdConfig>,
    pub telemetry: RefCell<Option<ServiceTelemetrySnapshot>>,
    pub defender: RefCell<Option<DefenderOptimizationState>>,
    /// An administrator prompt for Defender is open or its script runs.
    pub defender_busy: Cell<bool>,
    status: RefCell<Status>,
    /// Shown over the current page until it is answered.
    pub message: RefCell<Option<Prompt>>,
    /// Runs when the first button of `message` is pressed.
    confirmed: RefCell<Option<Box<dyn FnOnce()>>>,
    pub window: RefCell<Option<Window>>,
    pub go_to: Cell<Option<PageId>>,
    pub updates: RefCell<Option<Updates>>,
    /// Counts for the developer overlay. Costs nothing while that is off.
    pub counters: RefCell<Option<Telemetry>>,
    /// The program file was replaced: start it again after the end.
    pub restart: Cell<bool>,
    is_live: Cell<bool>,
    autostart: Cell<bool>,
    /// An administrator prompt about the start with Windows is open.
    autostart_busy: Cell<bool>,
    ui: UiHandle,
    refreshing: Cell<bool>,
    listeners: RefCell<Vec<Box<dyn Fn(Change)>>>,
}

/// News for the parts that are not pages, such as the tray icon and the taskbar strip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    Telemetry,
    Theme,
    Language,
    Monitor,
}

#[derive(Default)]
struct Status {
    text: String,
    /// Translated again when the language changes.
    is_idle: bool,
}

thread_local!(static APP: RefCell<Option<Rc<App>>> = const { RefCell::new(None) });

impl App {
    pub fn start(config: MinimalAdConfig, prefs: Prefs) -> windows::core::Result<Rc<Self>> {
        let log = paths::logs_dir(&paths::data_root()).join("defender-spikes.jsonl");
        let monitor = Arc::new(Monitor::new(config.performance_monitor.clone(), log)?);
        let app = Rc::new(Self {
            client: Arc::new(MinimalAdClient::new()),
            monitor,
            prefs,
            config: RefCell::new(config),
            telemetry: RefCell::default(),
            defender: RefCell::default(),
            defender_busy: Cell::new(false),
            status: RefCell::new(Status { text: String::new(), is_idle: true }),
            message: RefCell::default(),
            confirmed: RefCell::default(),
            window: RefCell::default(),
            go_to: Cell::new(None),
            updates: RefCell::default(),
            counters: RefCell::default(),
            restart: Cell::new(false),
            is_live: Cell::new(false),
            autostart: Cell::new(false),
            autostart_busy: Cell::new(false),
            ui: UiHandle::current(),
            refreshing: Cell::new(false),
            listeners: RefCell::default(),
        });
        APP.set(Some(app.clone()));
        Ok(app)
    }

    /// Breaks the cycle between the application and its windows, so that everything is dropped in order.
    pub fn end(&self) {
        self.listeners.borrow_mut().clear();
        self.updates.borrow_mut().take();
        self.counters.borrow_mut().take();
        self.window.borrow_mut().take();
        self.monitor.stop();
        APP.set(None);
    }

    pub fn attach_window(&self, window: Window) {
        *self.window.borrow_mut() = Some(window);
    }

    pub fn is_minimized(&self) -> bool {
        self.window.borrow().as_ref().is_some_and(Window::is_minimized)
    }

    /// The overview is on screen and shows live values.
    pub fn set_live(&self, live: bool) {
        self.is_live.set(live);
        self.monitor.set_overview_open(live);
    }

    /// The monitor has new values.
    pub fn sampled(&self) {
        if self.is_live.get()
            && let Some(window) = &*self.window.borrow()
        {
            window.waker().wake();
        }
    }

    pub fn listen(&self, listener: impl Fn(Change) + 'static) {
        self.listeners.borrow_mut().push(Box::new(listener));
    }

    pub fn notify(&self, change: Change) {
        for listener in &*self.listeners.borrow() {
            listener(change);
        }
        self.refresh_window();
    }

    pub fn refresh_window(&self) {
        // The window may be drawing right now, and then draws the news itself or is told after this event.
        if let Ok(window) = self.window.try_borrow()
            && let Some(window) = &*window
        {
            window.refresh();
        }
    }

    /// Does `work` on another thread and hands the result to `done` on this one.
    pub fn spawn<T: Send + 'static>(
        &self,
        work: impl FnOnce(&MinimalAdClient) -> T + Send + 'static,
        done: impl FnOnce(&Rc<App>, T) + Send + 'static,
    ) {
        let (client, ui) = (self.client.clone(), self.ui.clone());
        let started = std::thread::Builder::new().name("request".into()).spawn(move || {
            let running = Running::new();
            let result = work(&client);
            drop(running);
            ui.post(move || {
                if let Some(app) = APP.with_borrow(Clone::clone) {
                    done(&app, result);
                    app.refresh_window();
                }
            });
        });
        if let Err(error) = started {
            self.set_status(error.to_string());
        }
    }

    // --- Status line --------------------------------------------------------------------------------------------

    pub fn status(&self) -> String {
        let status = self.status.borrow();
        if status.is_idle { t("FooterReady").into() } else { status.text.clone() }
    }

    pub fn set_status(&self, text: impl Into<String>) {
        *self.status.borrow_mut() = Status { text: text.into(), is_idle: false };
        self.refresh_window();
    }

    /// Asks in the main window. `action` runs outside of any view when the first button is pressed.
    pub fn ask(&self, prompt: Prompt, action: impl FnOnce() + 'static) {
        self.show_window();
        self.show_message(prompt);
        *self.confirmed.borrow_mut() = Some(Box::new(action));
    }

    /// The button with this index was pressed.
    pub fn answer(&self, button: usize) {
        self.message.borrow_mut().take();
        let action = self.confirmed.borrow_mut().take();
        if let Some(action) = action.filter(|_| button == 0) {
            defer(action);
        }
    }

    pub fn show_message(&self, prompt: Prompt) {
        self.confirmed.borrow_mut().take();
        *self.message.borrow_mut() = Some(prompt);
        self.refresh_window();
    }

    pub fn warn(&self, text: impl Into<String>) {
        self.show_message(Prompt::message(PromptKind::Warning, "MinimalAD", text, t("ShellOk")));
    }

    // --- Requests -----------------------------------------------------------------------------------------------

    /// Current numbers of the service. Several calls at once become one.
    pub fn refresh_telemetry(&self) {
        if self.refreshing.replace(true) {
            return;
        }
        let counters = self.counters.borrow().clone();
        let ask = move |client: &MinimalAdClient| {
            let start = Instant::now();
            let telemetry = client.telemetry();
            if let Some(counters) = counters.filter(|_| telemetry.service_connected) {
                counters.ipc(start.elapsed());
            }
            telemetry
        };
        self.spawn(ask, |app, telemetry| {
            app.refreshing.set(false);
            *app.telemetry.borrow_mut() = Some(telemetry);
            app.notify(Change::Telemetry);
        });
    }

    pub fn load_config(&self) {
        self.spawn(
            |client| {
                let mut config = client.config();
                // Folders that a service without a signed-in user wrote down are replaced by those of this user.
                if minimalad_core::dev_environment::repair_config_paths(&mut config) {
                    let _ = client.save_config(&config);
                }
                config
            },
            |app, config| {
                let language = Language::from_code(&config.language);
                *app.config.borrow_mut() = config;
                app.notify(Change::Monitor);
                if language != i18n::current() {
                    app.show_language(language);
                }
            },
        );
    }

    /// Changes the configuration and hands it to the service.
    pub fn change_config(
        &self,
        change: impl FnOnce(&mut MinimalAdConfig),
        done: impl FnOnce(&Rc<App>, Result<(), String>) + Send + 'static,
    ) {
        change(&mut self.config.borrow_mut());
        let config = self.config.borrow().clone();
        self.spawn(move |client| client.save_config(&config).map_err(|e| e.to_string()), done);
    }

    /// Saves settings that the monitor uses already.
    pub fn save_monitor_config(&self, config: PerformanceMonitorConfig) {
        self.change_config(
            |all| all.performance_monitor = config,
            |app, result| {
                if let Err(error) = result {
                    app.set_status(error);
                }
            },
        );
    }

    /// As it was read last, for drawing.
    pub fn autostart(&self) -> bool {
        self.autostart.get()
    }

    /// Reads it again. A portable copy does not change Windows.
    pub fn is_autostart_on(&self) -> bool {
        if !self.autostart_busy.get() {
            self.autostart.set(!paths::is_redirected() && Autostart::default().is_enabled());
        }
        self.autostart.get()
    }

    /// False when it failed at once. Turning off the entry of the installation goes on in the background, because
    /// Windows asks for an administrator.
    pub fn set_autostart(&self, on: bool) -> bool {
        if paths::is_redirected() || self.autostart_busy.get() {
            return false;
        }
        let result = if on {
            std::env::current_exe()
                .map_err(|e| e.to_string())
                .and_then(|program| Autostart::default().enable(&program).map_err(|e| e.to_string()))
                .map(|()| false)
        } else {
            Autostart::default().disable().map_err(|e| e.to_string())
        };
        if let Err(error) = &result {
            self.set_status(error.as_str());
        }
        if result == Ok(true) {
            self.autostart_busy.set(true);
            self.autostart.set(false);
            self.spawn(|_| minimalad_startup::disable_for_all_users(), Self::autostart_done);
        } else {
            self.is_autostart_on();
        }
        result.is_ok()
    }

    fn autostart_done(self: &Rc<Self>, result: StartupSwitchResult) {
        self.autostart_busy.set(false);
        match result {
            StartupSwitchResult::Done => {}
            StartupSwitchResult::Cancelled => self.set_status(t("ShellAdminDeclined")),
            StartupSwitchResult::NotFound | StartupSwitchResult::Failed => self.warn(t("MonAutostartFailed")),
        }
        let is_on = self.is_autostart_on();
        let mut config = self.config.borrow().performance_monitor.clone();
        if config.auto_start_with_windows != is_on {
            config.auto_start_with_windows = is_on;
            self.save_monitor_config(config);
        }
        self.notify(Change::Monitor);
    }

    pub fn set_theme(&self, theme: Theme) {
        theme::set_theme(theme);
        self.prefs.set_theme(theme);
        self.restyle();
        self.notify(Change::Theme);
    }

    fn restyle(&self) {
        if let Some(window) = &*self.window.borrow() {
            window.restyle();
        }
    }

    pub fn set_language(&self, language: Language) {
        self.show_language(language);
        self.change_config(
            |config| config.language = language.code().into(),
            |app, result| {
                if let Err(error) = result {
                    app.set_status(error);
                }
            },
        );
    }

    fn show_language(&self, language: Language) {
        i18n::set_language(language);
        self.status.borrow_mut().is_idle = true;
        self.restyle();
        self.notify(Change::Language);
    }

    pub fn toggle_real_time(&self) {
        self.spawn(
            |client| client.toggle_real_time().map_err(|e| e.to_string()),
            |app, result| match result {
                Ok(telemetry) => {
                    *app.telemetry.borrow_mut() = Some(telemetry);
                    app.set_status(t("RealTimeToggled"));
                    app.notify(Change::Telemetry);
                    // The service needs a moment until its watchers run or are gone.
                    app.refresh_telemetry();
                }
                Err(error) => app.set_status(error),
            },
        );
    }

    pub fn update_signatures(&self) {
        self.set_status(t("UpdatingSignatures"));
        self.spawn(
            |client| client.update_signatures(&AtomicBool::new(false)).map_err(|e| e.to_string()),
            |app, result| {
                match result {
                    Ok(update) => app.set_status(format!("[{}] {}", update.source_used, update.message)),
                    Err(error) => app.set_status(error),
                }
                app.refresh_telemetry();
            },
        );
    }

    pub fn clear_scan_cache(&self) {
        self.spawn(
            |client| client.clear_scan_cache().map_err(|e| e.to_string()),
            |app, result| {
                app.set_status(result.map_or_else(|error| error, |()| t("CacheCleared").into()));
                app.refresh_telemetry();
            },
        );
    }

    // --- Defender -----------------------------------------------------------------------------------------------

    pub fn refresh_defender(&self) {
        let ask = |client: &MinimalAdClient| {
            crate::log::write_now("query: Defender settings");
            let state = client.defender_state();
            crate::log::write_now("answer: Defender settings");
            state
        };
        self.spawn(ask, |app, state| app.show_defender(state));
    }

    fn show_defender(&self, state: DefenderOptimizationState) {
        let mut shown = self.defender.borrow_mut();
        *shown = Some(match shown.take() {
            // After an administrator prompt in this session the exclusions are known. Windows hides them from this
            // process, so only the rest is new.
            Some(known)
                if state.exclusions_require_admin && known.query_succeeded && !known.exclusions_require_admin =>
            {
                DefenderOptimizationState {
                    scan_avg_cpu_load_factor: state.scan_avg_cpu_load_factor,
                    throttle_for_scheduled_scan_only: state.throttle_for_scheduled_scan_only,
                    disable_cpu_throttle_on_idle_scans: state.disable_cpu_throttle_on_idle_scans,
                    enable_low_cpu_priority: state.enable_low_cpu_priority,
                    ..known
                }
            }
            _ => state,
        });
    }

    /// Asks for administrator rights and sets the official limits of Defender. Protection stays on.
    pub fn optimize_defender(&self, include_exclusions: bool) {
        if self.defender_busy.replace(true) {
            return;
        }
        self.set_status(t(if include_exclusions { "StatusApplyingDefFull" } else { "StatusApplyingDefCpuOnly" }));
        let config = self.config.borrow().clone();
        self.spawn(
            move |client| {
                let _ = client.save_config(&config);
                let folders = &config.trusted_dev_directories;
                defender::apply_optimization(folders, include_exclusions, defender::DEFAULT_CPU_PERCENT)
            },
            move |app, result| {
                let key = if include_exclusions { "DefApplySuccessFull" } else { "DefApplySuccessCpuOnly" };
                app.defender_done(result, key, true);
            },
        );
    }

    pub fn restore_defender(&self) {
        if self.defender_busy.replace(true) {
            return;
        }
        self.set_status(t("StatusRestoringDef"));
        let folders = self.config.borrow().trusted_dev_directories.clone();
        self.spawn(
            move |_| defender::restore_defaults(&folders),
            |app, result| app.defender_done(result, "DefRestoreSuccess", false),
        );
    }

    fn defender_done(&self, result: DefenderActionResult, success: &str, tell: bool) {
        self.defender_busy.set(false);
        self.show_defender(result.updated_state);
        match result.outcome {
            DefenderActionOutcome::Applied => {
                self.set_status(t(success));
                if tell {
                    let text = format!("{}\n\n{}", t(success), t("MsgDefOptDoneExtra"));
                    self.show_message(Prompt::message(
                        PromptKind::Success,
                        t("MsgDefOptDoneTitle"),
                        text,
                        t("ShellOk"),
                    ));
                }
            }
            DefenderActionOutcome::Declined => self.set_status(t("ShellAdminDeclined")),
            DefenderActionOutcome::Failed => {
                self.set_status(result.message.clone());
                self.show_message(Prompt::message(
                    PromptKind::Warning,
                    t("MsgDefOptWarnTitle"),
                    result.message,
                    t("ShellOk"),
                ));
            }
        }
    }

    // --- Windows ------------------------------------------------------------------------------------------------

    pub fn show_window(&self) {
        let window = self.window.borrow().clone();
        if let Some(window) = window {
            window.show();
        }
    }

    pub fn show_page(&self, page: PageId) {
        self.go_to.set(Some(page));
        self.show_window();
        self.refresh_window();
    }

    /// Text for the tooltip of the tray icon.
    fn protection_text(&self) -> &'static str {
        match &*self.telemetry.borrow() {
            None => t("ServiceChecking"),
            Some(telemetry) if !telemetry.service_connected => t("TrayStatusStandalone"),
            Some(telemetry) if telemetry.real_time_protection_running => t("TrayStatusRunning"),
            Some(_) => t("TrayStatusPaused"),
        }
    }

    pub fn tray_tip(&self) -> String {
        tf!("TrayTooltipFmt", self.protection_text())
    }
}

type Action = Box<dyn FnOnce()>;
thread_local!(static TIMERS: RefCell<Vec<(usize, Action)>> = const { RefCell::new(Vec::new()) });

/// Runs `action` once on this thread, which must have a message loop.
pub fn after(delay: Duration, action: impl FnOnce() + 'static) {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{KillTimer, SetTimer};

    unsafe extern "system" fn fired(_: HWND, _: u32, id: usize, _: u32) {
        // SAFETY: the timer belongs to this thread and has no window.
        let _ = unsafe { KillTimer(None, id) };
        let action = TIMERS.with_borrow_mut(|all| {
            let index = all.iter().position(|(timer, _)| *timer == id)?;
            Some(all.swap_remove(index).1)
        });
        if let Some(action) = action {
            action();
        }
    }
    let milliseconds = u32::try_from(delay.as_millis()).unwrap_or(u32::MAX).min(0x7FFF_FFFF);
    // SAFETY: `fired` has the right signature and lives as long as the program.
    let id = unsafe { SetTimer(None, 0, milliseconds, Some(fired)) };
    if id != 0 {
        TIMERS.with_borrow_mut(|all| all.push((id, Box::new(action))));
    }
}
