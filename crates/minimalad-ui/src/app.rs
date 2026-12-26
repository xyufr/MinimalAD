//! What all windows of the program share: the connection to the service, the monitor, the settings and the tray icon.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use minimalad_antivirus::defender::{self, DefenderActionOutcome, DefenderActionResult, DefenderOptimizationState};
use minimalad_antivirus::models::ServiceTelemetrySnapshot;
use minimalad_core::config::{MinimalAdConfig, PerformanceMonitorConfig};
use minimalad_core::i18n::{self, Language, t};
use minimalad_core::{paths, tf};
use minimalad_ipc::MinimalAdClient;
use minimalad_performance::Monitor;
use minimalad_toolkit::{Prompt, PromptKind, Theme, UiHandle, Waker, Window, theme};

use crate::prefs::Prefs;
use crate::shell::PageId;

pub struct App {
    pub client: Arc<MinimalAdClient>,
    pub monitor: Arc<Monitor>,
    pub prefs: Prefs,
    pub started: Instant,
    pub config: RefCell<MinimalAdConfig>,
    pub telemetry: RefCell<Option<ServiceTelemetrySnapshot>>,
    pub defender: RefCell<Option<DefenderOptimizationState>>,
    /// An administrator prompt for Defender is open or its script runs.
    pub defender_busy: Cell<bool>,
    status: RefCell<Status>,
    /// Shown over the current page until it is answered.
    pub message: RefCell<Option<Prompt>>,
    pub window: RefCell<Option<Window>>,
    pub go_to: Cell<Option<PageId>>,
    ui: UiHandle,
    main_waker: Arc<WindowWaker>,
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

/// Wakes the main window from the sampling thread, but only while it shows live values.
#[derive(Default)]
pub struct WindowWaker {
    waker: std::sync::Mutex<Option<Waker>>,
    wanted: AtomicBool,
}

impl WindowWaker {
    pub fn sampled(&self) {
        if self.wanted.load(Ordering::Relaxed)
            && let Some(waker) = &*self.waker.lock().unwrap_or_else(|e| e.into_inner())
        {
            waker.wake();
        }
    }
}

thread_local!(static APP: RefCell<Option<Rc<App>>> = const { RefCell::new(None) });

impl App {
    pub fn start(config: MinimalAdConfig, prefs: Prefs, started: Instant) -> windows::core::Result<Rc<Self>> {
        let log = paths::logs_dir(&paths::data_root()).join("defender-spikes.jsonl");
        let monitor = Arc::new(Monitor::new(config.performance_monitor.clone(), log)?);
        let app = Rc::new(Self {
            client: Arc::new(MinimalAdClient::new()),
            monitor,
            prefs,
            started,
            config: RefCell::new(config),
            telemetry: RefCell::default(),
            defender: RefCell::default(),
            defender_busy: Cell::new(false),
            status: RefCell::new(Status { text: String::new(), is_idle: true }),
            message: RefCell::default(),
            window: RefCell::default(),
            go_to: Cell::new(None),
            ui: UiHandle::current(),
            main_waker: Arc::default(),
            refreshing: Cell::new(false),
            listeners: RefCell::default(),
        });
        APP.set(Some(app.clone()));
        Ok(app)
    }

    /// Breaks the cycle between the application and its windows, so that everything is dropped in order.
    pub fn end(&self) {
        self.listeners.borrow_mut().clear();
        self.window.borrow_mut().take();
        self.monitor.stop();
        APP.set(None);
    }

    pub fn main_waker(&self) -> Arc<WindowWaker> {
        self.main_waker.clone()
    }

    pub fn attach_window(&self, window: Window) {
        *self.main_waker.waker.lock().unwrap_or_else(|e| e.into_inner()) = Some(window.waker());
        *self.window.borrow_mut() = Some(window);
    }

    /// The overview is on screen and shows live values.
    pub fn set_live(&self, live: bool) {
        self.main_waker.wanted.store(live, Ordering::Relaxed);
        self.monitor.set_overview_open(live);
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
            let result = work(&client);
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

    pub fn show_message(&self, prompt: Prompt) {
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
        self.spawn(MinimalAdClient::telemetry, |app, telemetry| {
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
                app.monitor.set_config(config.performance_monitor.clone());
                *app.config.borrow_mut() = config;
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

    pub fn save_monitor_config(&self, config: PerformanceMonitorConfig) {
        self.monitor.set_config(config.clone());
        self.change_config(
            |all| all.performance_monitor = config,
            |app, result| {
                if let Err(error) = result {
                    app.set_status(error);
                }
            },
        );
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
        self.spawn(MinimalAdClient::defender_state, |app, state| app.show_defender(state));
    }

    fn show_defender(&self, state: DefenderOptimizationState) {
        let mut shown = self.defender.borrow_mut();
        *shown = Some(match shown.take() {
            // After an administrator prompt in this session the exclusions are known. Windows hides them from this
            // process, so only the rest is new.
            Some(known) if state.exclusions_require_admin && known.query_succeeded && !known.exclusions_require_admin => {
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

    /// Text for the tooltip of the tray icon and for the badge at the top.
    pub fn protection_text(&self) -> &'static str {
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
