use crossbeam_channel::{Receiver, Sender, unbounded};
use minimalad_antivirus::{
    BuiltinClamFormatEngine, CompositeAntivirusEngine, DefenderOptimizationState,
    DefenderOptimizer, FileScanCache, QuarantineItem, QuarantineManager, ScanResult,
    ServiceTelemetrySnapshot, SignatureUpdater, WscComplianceInspector, WscComplianceReport,
};
use minimalad_capture::{
    AnnotationItem, AnnotationTool, BgraFrame, UndoHistory, detect_simd_capability,
};
use minimalad_cleanup::{CleanupCategory, CleanupResult, run_category};
use minimalad_core::config::{
    ConfigStore, MinimalAdConfig, TaskbarDisplayMode, TaskbarPlacementMode, UserPreferences,
};
use minimalad_core::format::now_iso_utc;
use minimalad_core::i18n::Language;
use minimalad_core::paths::MinimalAdPaths;
use minimalad_core::theme::AppTheme;
use minimalad_disk::{
    DiskFileType, DiskScanTree, DiskUsageScanner, DiskVolume, ScanControl, list_volumes,
};
use minimalad_ipc::{IpcRequest, PipeIpcClient};
use minimalad_ocr::{OcrLanguageInfo, available_ocr_languages};
use minimalad_performance::{
    DefenderSpikeTracker, DevOverlayMetrics, HistoryRange, MultiTierHistoryStore, PerfHistoryPoint,
    PerfSnapshot, SystemMetricsCollector,
};
use minimalad_recording::MouseEffect;
use minimalad_renderer::icons::IconKind;
use minimalad_renderer::layout::{Rect, Tween};
use minimalad_startup::{StartupItem, read_startup_inventory};
use minimalad_update::{AppRelease, AppVersion};
use minimalad_win32::process::sample_self_process;
use minimalad_win32::registry::{load_csharp_hkcu_preferences, save_theme_to_hkcu};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Instant;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};

pub const WM_BG_RESULT: u32 = WM_APP + 120;

/// Messages delivered from background worker threads to the Win32 UI thread (zero UI blocking).
pub enum BgEvent {
    DiskProgress {
        files: u64,
        bytes: u64,
    },
    DiskComplete(DiskScanTree),
    CleanupComplete {
        results: Vec<CleanupResult>,
        status: Option<String>,
    },
    StartupComplete(Vec<StartupItem>),
    OcrLanguagesComplete(Vec<OcrLanguageInfo>),
    OcrTextComplete {
        text: String,
        status: String,
    },
    QuickScanComplete {
        results: Vec<ScanResult>,
        status: String,
    },
    SignatureUpdateComplete {
        status: String,
    },
    UpdateCheckComplete {
        status: String,
        release: Option<AppRelease>,
        footer: Option<String>,
    },
    RefreshAllComplete {
        volumes: Vec<DiskVolume>,
        wsc: WscComplianceReport,
        def_opt: DefenderOptimizationState,
        status: String,
    },
    ServiceTelemetryComplete {
        snap: ServiceTelemetrySnapshot,
        latency_us: u64,
    },
}

fn post_bg(tx: &Sender<BgEvent>, notify_hwnd: Option<isize>, ev: BgEvent) {
    let _ = tx.send(ev);
    if let Some(raw) = notify_hwnd
        && raw != 0
    {
        unsafe {
            let _ = PostMessageW(
                Some(HWND(raw as *mut std::ffi::c_void)),
                WM_BG_RESULT,
                WPARAM(0),
                LPARAM(0),
            );
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NavTab {
    Overview,
    Performance,
    Antivirus,
    DiskUsage,
    Cleanup,
    Startup,
    Screenshot,
    Recording,
    Settings,
    About,
}

impl NavTab {
    pub const ALL: [NavTab; 10] = [
        Self::Overview,
        Self::Performance,
        Self::Antivirus,
        Self::DiskUsage,
        Self::Cleanup,
        Self::Startup,
        Self::Screenshot,
        Self::Recording,
        Self::Settings,
        Self::About,
    ];

    pub const fn icon(self) -> IconKind {
        match self {
            Self::Overview => IconKind::Overview,
            Self::Performance => IconKind::Performance,
            Self::Antivirus => IconKind::Antivirus,
            Self::DiskUsage => IconKind::DiskUsage,
            Self::Cleanup => IconKind::Cleanup,
            Self::Startup => IconKind::Startup,
            Self::Screenshot => IconKind::Screenshot,
            Self::Recording => IconKind::Recording,
            Self::Settings => IconKind::Settings,
            Self::About => IconKind::About,
        }
    }

    pub const fn i18n_key(self) -> &'static str {
        match self {
            Self::Overview => "NavOverview",
            Self::Performance => "NavPerformance",
            Self::Antivirus => "NavAntivirus",
            Self::DiskUsage => "NavDiskUsage",
            Self::Cleanup => "NavCleanup",
            Self::Startup => "NavStartup",
            Self::Screenshot => "NavScreenshot",
            Self::Recording => "NavRecording",
            Self::Settings => "NavSettings",
            Self::About => "NavAbout",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AntivirusSubTab {
    Scan,
    DevTools,
    Engine,
    Quarantine,
    WscAudit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiskViewMode {
    Treemap,
    Folders,
    LargeFiles,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcessSortTab {
    Cpu,
    Ram,
    Disk,
}

/// Clickable UI action dispatched from immediate-mode Direct2D hit regions.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(dead_code)]
pub enum UiAction {
    SelectNav(NavTab),
    SelectAvSub(AntivirusSubTab),
    SelectDiskView(DiskViewMode),
    SelectHistoryRange(HistoryRange),
    SelectProcessSort(ProcessSortTab),
    CycleTheme,
    SetTheme(AppTheme),
    CycleLanguage,
    SetLanguage(Language),
    ToggleMica,
    ToggleLowPower,
    ToggleReducedMotion,
    ToggleDevOverlay,
    ToggleFlyout,
    ToggleRealTime,
    QuickScanDownloads,
    UpdateSignatures,
    ClearScanCache,
    RefreshAll,
    CheckUpdates,
    ScanDiskVolume(String),
    CancelDiskScan,
    NavigateDiskFolder(u32),
    DiskFolderUp,
    ToggleCleanupCat(CleanupCategory),
    ScanCleanup,
    RunCleanup,
    RefreshStartup,
    ToggleStartupFilterEnabled,
    ToggleStartupFilterWinTasks,
    ToggleStartupItem(usize),
    TakeScreenshot,
    RunOcrOnLastCapture,
    CopyLastCapture,
    SaveLastCapturePng,
    SaveLastCapturePdf,
    SelectAnnotationTool(AnnotationTool),
    UndoAnnotation,
    RedoAnnotation,
    ToggleRecording,
    ToggleRecordingFps,
    ToggleRecordingAudio,
    CycleMouseEffect,
    ToggleTaskbarEnabled,
    CycleTaskbarMode,
    CycleTaskbarPlacement,
    CycleRefreshInterval,
    ExportPerfCsv,
    OpenTaskManager,
    OpenDefenderSettings,
    ApplyDefenderCap5,
    RestoreDefenderDefaults,
    InstallerToggleService,
    InstallerToggleAutostart,
    InstallerStartInstall,
    InstallerRunPortable,
    DevOverlayCollapse,
    DevOverlayClose,
    DevOverlayExportCsv,
    DevOverlayExportJson,
    FlyoutTogglePin,
    FlyoutClose,
    OpenMainDashboard,
}

#[derive(Debug, Clone)]
pub struct HitTarget {
    pub rect: Rect,
    pub action: UiAction,
    #[allow(dead_code)]
    pub label: String,
}

/// Central mutable state driving all native MinimalAD windows.
pub struct AppState {
    pub paths: MinimalAdPaths,
    pub config_store: ConfigStore,
    pub config: MinimalAdConfig,
    pub prefs: UserPreferences,
    pub language: Language,
    pub active_tab: NavTab,
    pub av_subtab: AntivirusSubTab,
    pub disk_view: DiskViewMode,
    pub history_range: HistoryRange,
    pub proc_sort: ProcessSortTab,

    // Live UI interaction & animations
    pub mouse_x: f32,
    pub mouse_y: f32,
    pub mouse_down: bool,
    pub scroll_y: f32,
    pub hit_targets: Vec<HitTarget>,
    pub flyout_hit_targets: Vec<HitTarget>,
    pub dev_hit_targets: Vec<HitTarget>,
    pub nav_indicator_y: Tween,
    pub status_footer: String,
    pub cached_self_ram_mb: f64,
    pub pending_capture_overlay: bool,
    pub pending_open_dashboard: bool,

    // Non-blocking background worker channel
    pub bg_tx: Sender<BgEvent>,
    pub bg_rx: Receiver<BgEvent>,
    pub notify_hwnd: Option<isize>,

    // Telemetry & Performance
    pub startup_time_ms: f64,
    pub collector: SystemMetricsCollector,
    pub perf: PerfSnapshot,
    pub history: MultiTierHistoryStore,
    pub spikes: DefenderSpikeTracker,
    pub flyout_open: bool,
    pub flyout_pinned: bool,
    pub dev_overlay_open: bool,
    pub dev_overlay_collapsed: bool,
    pub dev_metrics: DevOverlayMetrics,
    pub dev_metrics_history: Vec<f32>,
    pub prev_self_cpu_100ns: u64,
    pub prev_self_sample: Instant,
    pub last_ipc_latency_us: u64,

    // Antivirus & Service
    pub ipc_client: PipeIpcClient,
    pub local_engine: Option<Arc<CompositeAntivirusEngine>>,
    pub local_quarantine: Option<Arc<QuarantineManager>>,
    pub telemetry: ServiceTelemetrySnapshot,
    pub wsc_report: WscComplianceReport,
    pub defender_opt: DefenderOptimizationState,
    pub quarantine_items: Vec<QuarantineItem>,
    pub manual_scan_results: Vec<ScanResult>,

    // Disk Usage
    pub volumes: Vec<DiskVolume>,
    pub disk_tree: Option<DiskScanTree>,
    pub disk_current_folder: u32,
    pub disk_file_types: Vec<DiskFileType>,
    pub disk_scanning: bool,
    pub disk_scan_files: u64,
    pub disk_scan_bytes: u64,
    pub disk_control: Arc<ScanControl>,

    // Cleanup
    pub cleanup_selected: HashSet<CleanupCategory>,
    pub cleanup_results: Vec<CleanupResult>,
    pub cleanup_scanning: bool,

    // Startup
    pub startup_items: Vec<StartupItem>,
    pub startup_loaded: bool,
    pub startup_scanning: bool,
    pub startup_enabled_only: bool,
    pub startup_hide_windows_tasks: bool,

    // Capture & OCR
    pub last_capture: Option<BgraFrame>,
    pub active_tool: AnnotationTool,
    pub undo_history: UndoHistory<AnnotationItem>,
    pub ocr_languages: Vec<OcrLanguageInfo>,
    pub ocr_result_text: String,

    // Screen Recording
    pub recording_active: bool,
    pub recording_started: Option<Instant>,
    pub recording_audio_enabled: bool,
    pub recording_fps: u32,
    pub recording_mouse_effect: MouseEffect,

    // Updater
    pub update_status: String,
    pub available_release: Option<AppRelease>,

    // Native Installer window state
    pub installer_path: String,
    pub installer_service: bool,
    pub installer_autostart: bool,
    pub installer_progress: f32,
    pub installer_status: String,
}

impl AppState {
    pub fn new(paths: MinimalAdPaths, startup_instant: Instant) -> Self {
        let _ = paths.ensure_dirs();
        let config_store = ConfigStore::new(&paths);
        let config = config_store.load();
        let language = Language::from_code(&config.language);

        let mut prefs = UserPreferences::default();
        if let Ok(raw) = std::fs::read_to_string(paths.user_prefs_file())
            && let Ok(p) = serde_json::from_str::<UserPreferences>(&raw)
        {
            prefs = p;
        } else {
            load_csharp_hkcu_preferences(&mut prefs);
        }

        let mut collector = SystemMetricsCollector::new();
        let perf = collector.sample(false, false, false, false, false);
        let mut history =
            MultiTierHistoryStore::new(config.performance_monitor.history_retention_hours);
        history.push_snapshot(&perf);
        let spikes = DefenderSpikeTracker::new(paths.defender_spikes_log());

        let cleanup_selected: HashSet<CleanupCategory> = CleanupCategory::ALL
            .into_iter()
            .filter(|c| c.default_selected())
            .collect();

        let self_snap = sample_self_process();
        let wsc_report = WscComplianceInspector::inspect();
        let defender_opt = DefenderOptimizer::query_current_state();
        let volumes = list_volumes();

        let (bg_tx, bg_rx) = unbounded();
        let self_ram_mb = self_snap.private_bytes as f64 / (1024.0 * 1024.0);
        Self {
            paths,
            config_store,
            config,
            prefs: prefs.clone(),
            language,
            active_tab: NavTab::Overview,
            av_subtab: AntivirusSubTab::Scan,
            disk_view: DiskViewMode::Treemap,
            history_range: HistoryRange::Seconds60,
            proc_sort: ProcessSortTab::Cpu,
            mouse_x: -1.0,
            mouse_y: -1.0,
            mouse_down: false,
            scroll_y: 0.0,
            hit_targets: Vec::with_capacity(64),
            flyout_hit_targets: Vec::with_capacity(16),
            dev_hit_targets: Vec::with_capacity(8),
            nav_indicator_y: Tween::settled(0.0),
            status_footer: format!(
                "{} • F1: Screenshot • Ctrl+F1: Record",
                language.get("FooterReady")
            ),
            cached_self_ram_mb: self_ram_mb,
            pending_capture_overlay: false,
            pending_open_dashboard: false,
            bg_tx,
            bg_rx,
            notify_hwnd: None,
            startup_time_ms: startup_instant.elapsed().as_secs_f64() * 1000.0,
            collector,
            perf,
            history,
            spikes,
            flyout_open: false,
            flyout_pinned: false,
            dev_overlay_open: prefs.dev_overlay_enabled,
            dev_overlay_collapsed: false,
            dev_metrics: DevOverlayMetrics::default(),
            dev_metrics_history: Vec::with_capacity(60),
            prev_self_cpu_100ns: self_snap.cpu_time_100ns,
            prev_self_sample: Instant::now(),
            last_ipc_latency_us: 0,
            ipc_client: PipeIpcClient::new(),
            local_engine: None,
            local_quarantine: None,
            telemetry: ServiceTelemetrySnapshot {
                active_engine: BuiltinClamFormatEngine::ENGINE_NAME.to_string(),
                ..Default::default()
            },
            wsc_report,
            defender_opt,
            quarantine_items: Vec::new(),
            manual_scan_results: Vec::new(),
            volumes,
            disk_tree: None,
            disk_current_folder: 0,
            disk_file_types: Vec::new(),
            disk_scanning: false,
            disk_scan_files: 0,
            disk_scan_bytes: 0,
            disk_control: Arc::new(ScanControl::default()),
            cleanup_selected,
            cleanup_results: Vec::new(),
            cleanup_scanning: false,
            startup_items: Vec::new(),
            startup_loaded: false,
            startup_scanning: false,
            startup_enabled_only: true,
            startup_hide_windows_tasks: true,
            last_capture: None,
            active_tool: AnnotationTool::Shape,
            undo_history: UndoHistory::new(),
            ocr_languages: Vec::new(),
            ocr_result_text: String::new(),
            recording_active: false,
            recording_started: None,
            recording_audio_enabled: true,
            recording_fps: prefs.recording_fps,
            recording_mouse_effect: MouseEffect::parse(&prefs.recording_mouse_effect),
            update_status: language.get("UpdateCheck").to_string(),
            available_release: None,
            installer_path: MinimalAdPaths::DEFAULT_INSTALL_DIR.to_string(),
            installer_service: true,
            installer_autostart: true,
            installer_progress: 0.0,
            installer_status: "Ready to install MinimalAD Rust Native (Zero .NET / Zero WebView2)"
                .to_string(),
        }
    }

    pub fn spawn_refresh_service_telemetry(&mut self) {
        let tx = self.bg_tx.clone();
        let nh = self.notify_hwnd;
        let _ = std::thread::Builder::new()
            .name("mad-ipc-refresh".into())
            .spawn(move || {
                let client = PipeIpcClient::new();
                let req = IpcRequest {
                    action: "GetTelemetry".to_string(),
                    target_path: None,
                    payload_json: None,
                };
                if let Ok((resp, lat)) = client.send(&req, 200)
                    && resp.success
                    && let Some(payload) = resp.payload_json
                    && let Ok(snap) = serde_json::from_str::<ServiceTelemetrySnapshot>(&payload)
                {
                    post_bg(
                        &tx,
                        nh,
                        BgEvent::ServiceTelemetryComplete {
                            snap,
                            latency_us: lat,
                        },
                    );
                }
            });
    }

    /// Drains all completed background worker events on the UI thread (non-blocking).
    pub fn drain_bg_events(&mut self) -> bool {
        let mut changed = false;
        while let Ok(ev) = self.bg_rx.try_recv() {
            changed = true;
            match ev {
                BgEvent::DiskProgress { files, bytes } => {
                    self.disk_scan_files = files;
                    self.disk_scan_bytes = bytes;
                    self.status_footer = format!(
                        "Scanning disk... {} files ({})",
                        minimalad_core::format::format_int_commas(files),
                        minimalad_core::format::format_bytes(bytes)
                    );
                }
                BgEvent::DiskComplete(tree) => {
                    self.disk_scanning = false;
                    self.disk_current_folder = 0;
                    self.disk_file_types = tree.file_types(0);
                    self.status_footer = format!(
                        "Scanned {} files in {:.0} ms",
                        minimalad_core::format::format_int_commas(tree.nodes[0].files as u64),
                        tree.elapsed_ms
                    );
                    self.disk_tree = Some(tree);
                }
                BgEvent::CleanupComplete { results, status } => {
                    self.cleanup_scanning = false;
                    self.cleanup_results = results;
                    if let Some(s) = status {
                        self.status_footer = s;
                    }
                }
                BgEvent::StartupComplete(items) => {
                    self.startup_scanning = false;
                    self.startup_loaded = true;
                    self.status_footer = format!("Loaded {} startup items", items.len());
                    self.startup_items = items;
                }
                BgEvent::OcrLanguagesComplete(langs) => {
                    self.ocr_languages = langs;
                }
                BgEvent::OcrTextComplete { text, status } => {
                    self.ocr_result_text = text;
                    self.status_footer = status;
                }
                BgEvent::QuickScanComplete { results, status } => {
                    self.manual_scan_results = results;
                    self.status_footer = status;
                    self.spawn_refresh_service_telemetry();
                }
                BgEvent::SignatureUpdateComplete { status } => {
                    self.status_footer = status;
                    self.spawn_refresh_service_telemetry();
                }
                BgEvent::UpdateCheckComplete {
                    status,
                    release,
                    footer,
                } => {
                    self.update_status = status;
                    self.available_release = release;
                    if let Some(f) = footer {
                        self.status_footer = f;
                    }
                }
                BgEvent::RefreshAllComplete {
                    volumes,
                    wsc,
                    def_opt,
                    status,
                } => {
                    self.volumes = volumes;
                    self.wsc_report = wsc;
                    self.defender_opt = def_opt;
                    self.status_footer = status;
                }
                BgEvent::ServiceTelemetryComplete { snap, latency_us } => {
                    self.telemetry = snap;
                    self.last_ipc_latency_us = latency_us;
                }
            }
        }
        changed
    }

    pub fn spawn_ocr_for_frame(&mut self, frame: BgraFrame) {
        self.last_capture = Some(frame.clone());
        self.active_tab = NavTab::Screenshot;
        self.status_footer = "Running offline Windows OCR...".to_string();
        let lang = self.prefs.ocr_language.clone();
        let tx = self.bg_tx.clone();
        let nh = self.notify_hwnd;
        let _ = std::thread::Builder::new()
            .name("mad-ocr".into())
            .spawn(move || {
                let (text, status) = match minimalad_ocr::recognize_bgra(
                    &frame.data,
                    frame.width,
                    frame.height,
                    lang.as_deref(),
                ) {
                    Ok(txt) if txt.is_empty() => (
                        "(No text detected)".to_string(),
                        "Offline Windows OCR complete (no text detected)".to_string(),
                    ),
                    Ok(txt) => (txt, "Offline Windows OCR complete".to_string()),
                    Err(e) => (String::new(), format!("OCR error: {e}")),
                };
                post_bg(&tx, nh, BgEvent::OcrTextComplete { text, status });
            });
    }

    pub fn ensure_local_antivirus(&mut self) {
        if self.local_engine.is_none() {
            let builtin = Arc::new(BuiltinClamFormatEngine::new(self.paths.signatures_dir()));
            let cache = Arc::new(FileScanCache::load_or_new(
                self.paths.scan_cache_file(),
                self.config.max_scan_cache_entries,
            ));
            let comp = Arc::new(CompositeAntivirusEngine::new(
                builtin,
                cache,
                &self.paths.data_root,
                &self.config.clam_av_directory,
            ));
            self.local_engine = Some(comp);
            self.local_quarantine = Some(Arc::new(QuarantineManager::new(
                self.paths.quarantine_dir(),
            )));
        }
    }

    pub fn save_user_prefs(&self) {
        let _ = self.paths.ensure_dirs();
        if let Ok(json) = serde_json::to_string_pretty(&self.prefs) {
            let _ = std::fs::write(self.paths.user_prefs_file(), json);
        }
        save_theme_to_hkcu(self.prefs.theme);
    }

    pub fn sample_performance_tick(
        &mut self,
        main_visible: bool,
        render_us: u64,
        frame_us: u64,
        fps: f32,
    ) {
        let detail = self.flyout_open || (main_visible && self.active_tab == NavTab::Performance);
        let enabled = &self.config.performance_monitor.enabled_metrics;
        let need_gpu = detail
            || (main_visible && self.active_tab == NavTab::Overview)
            || enabled.contains(&minimalad_core::config::PerfMetricKind::Gpu);
        let need_disk = detail || enabled.contains(&minimalad_core::config::PerfMetricKind::Ssd);
        let need_net = detail || enabled.contains(&minimalad_core::config::PerfMetricKind::Net);

        let mut snap = self.collector.sample(
            detail,
            need_gpu,
            need_disk,
            need_net,
            self.spikes.is_spike_active(),
        );
        self.history.push_snapshot(&snap);
        let (avg24, peak24) = self.history.defender_24h_stats();
        snap.defender_24h_avg_cpu = avg24;
        snap.defender_24h_peak_cpu = peak24;

        let now_s = snap.timestamp_unix_ms / 1000;
        let _ = self.spikes.evaluate(
            now_s,
            snap.defender_cpu_percent,
            &snap.top_cpu_processes,
            &self.config.performance_monitor,
        );
        self.perf = snap;
        if main_visible || self.dev_overlay_open {
            let sp = sample_self_process();
            self.cached_self_ram_mb = sp.private_bytes as f64 / (1024.0 * 1024.0);
        }

        // Only sample Developer Performance Overlay when enabled (0 overhead when closed!)
        if self.dev_overlay_open {
            let sp = sample_self_process();
            let dt = self.prev_self_sample.elapsed().as_secs_f64().max(0.05);
            let dcpu = sp.cpu_time_100ns.saturating_sub(self.prev_self_cpu_100ns) as f64 * 1e-7;
            let cpus = std::thread::available_parallelism()
                .map(|n| n.get() as f64)
                .unwrap_or(4.0);
            let cpu_pct = ((dcpu / (dt * cpus)) * 100.0).clamp(0.0, 100.0);
            self.prev_self_cpu_100ns = sp.cpu_time_100ns;
            self.prev_self_sample = Instant::now();

            self.dev_metrics = DevOverlayMetrics {
                timestamp_utc: now_iso_utc(),
                process_cpu_percent: cpu_pct,
                private_bytes: sp.private_bytes,
                working_set_bytes: sp.working_set_bytes,
                private_working_set_bytes: sp.private_working_set_bytes,
                peak_memory_bytes: sp.peak_working_set_bytes,
                thread_count: sp.thread_count,
                handle_count: sp.handle_count,
                gdi_objects: sp.gdi_objects,
                user_objects: sp.user_objects,
                gpu_memory_mb: self.perf.gpu_vram_used_mb,
                fps,
                frame_time_ms: frame_us as f64 / 1000.0,
                render_time_ms: render_us as f64 / 1000.0,
                cpu_sampling_time_ms: self.perf.sampling_duration_us as f64 / 1000.0,
                disk_io_bytes_per_sec: (sp.io_read_bytes + sp.io_write_bytes) as f64 / dt,
                allocation_rate_kb_per_sec: 0.0,
                startup_time_ms: self.startup_time_ms,
                ipc_latency_ms: self.last_ipc_latency_us as f64 / 1000.0,
                active_workers: if self.disk_scanning { 4 } else { 0 }
                    + if self.recording_active { 2 } else { 0 },
            };
            if self.dev_metrics_history.len() >= 60 {
                self.dev_metrics_history.remove(0);
            }
            self.dev_metrics_history
                .push(sp.private_bytes as f32 / (1024.0 * 1024.0));
        }
    }

    pub fn refresh_service_telemetry(&mut self) {
        let req = IpcRequest {
            action: "GetTelemetry".to_string(),
            target_path: None,
            payload_json: None,
        };
        if let Ok((resp, lat)) = self.ipc_client.send(&req, 200)
            && resp.success
            && let Some(payload) = resp.payload_json
            && let Ok(snap) = serde_json::from_str::<ServiceTelemetrySnapshot>(&payload)
        {
            self.last_ipc_latency_us = lat;
            self.telemetry = snap;
            return;
        }
        // Standalone local fallback (lazy init)
        self.ensure_local_antivirus();
        if let (Some(eng), Some(qm)) = (&self.local_engine, &self.local_quarantine) {
            self.telemetry = ServiceTelemetrySnapshot {
                service_connected: false,
                real_time_protection_running: self.config.real_time_protection_enabled,
                active_engine: eng.active_engine_name(self.config.engine_mode).to_string(),
                external_clam_av_available: eng.external_available(),
                database_info: eng.builtin().database().info().clone(),
                total_files_scanned: eng.total_scanned(),
                total_threats_detected: eng.total_threats(),
                total_dev_optimization_skipped: eng.total_dev_skipped(),
                scan_cache_count: eng.cache().len(),
                scan_cache_hits: eng.cache().hits(),
                scan_cache_misses: eng.cache().misses(),
                quarantine_count: qm.list_items().len(),
                active_watched_directories: self.config.monitored_directories.len(),
                ..Default::default()
            };
            self.quarantine_items = qm.list_items();
        }
    }

    pub fn sparkline_points(&self) -> Vec<PerfHistoryPoint> {
        let mut buf = [PerfHistoryPoint::default(); 32];
        let n = self.history.copy_recent_sparkline(&mut buf);
        buf[..n].to_vec()
    }

    pub fn handle_action(&mut self, action: UiAction) {
        let reduced = self.prefs.reduced_motion || minimalad_win32::is_reduced_motion();
        match action {
            UiAction::SelectNav(tab) => {
                self.active_tab = tab;
                self.scroll_y = 0.0;
                let idx = NavTab::ALL.iter().position(|&t| t == tab).unwrap_or(0);
                self.nav_indicator_y
                    .animate_to(idx as f32 * 42.0, 160, reduced);
                if tab == NavTab::Startup && !self.startup_loaded && !self.startup_scanning {
                    self.spawn_startup_scan();
                }
                if tab == NavTab::Cleanup
                    && self.cleanup_results.is_empty()
                    && !self.cleanup_scanning
                {
                    self.spawn_cleanup_scan();
                }
                if tab == NavTab::Screenshot && self.ocr_languages.is_empty() {
                    let tx = self.bg_tx.clone();
                    let nh = self.notify_hwnd;
                    let _ = std::thread::Builder::new()
                        .name("mad-ocr-langs".into())
                        .spawn(move || {
                            post_bg(
                                &tx,
                                nh,
                                BgEvent::OcrLanguagesComplete(available_ocr_languages()),
                            );
                        });
                }
            }
            UiAction::SelectAvSub(sub) => self.av_subtab = sub,
            UiAction::SelectDiskView(view) => self.disk_view = view,
            UiAction::SelectHistoryRange(r) => self.history_range = r,
            UiAction::SelectProcessSort(s) => self.proc_sort = s,
            UiAction::CycleTheme => {
                self.prefs.theme = self.prefs.theme.next();
                self.save_user_prefs();
                self.status_footer = format!("Theme switched to {}", self.prefs.theme.as_str());
            }
            UiAction::SetTheme(t) => {
                self.prefs.theme = t;
                self.save_user_prefs();
            }
            UiAction::CycleLanguage => {
                self.language = self.language.next();
                self.config.language = self.language.code().to_string();
                if self.available_release.is_none() {
                    self.update_status = self.language.get("UpdateCheck").to_string();
                }
                let _ = self.config_store.save(&self.config);
                self.status_footer = format!("Language: {}", self.language.display_name());
            }
            UiAction::SetLanguage(lang) => {
                self.language = lang;
                self.config.language = lang.code().to_string();
                if self.available_release.is_none() {
                    self.update_status = self.language.get("UpdateCheck").to_string();
                }
                let _ = self.config_store.save(&self.config);
            }
            UiAction::ToggleMica => {
                self.prefs.use_mica = !self.prefs.use_mica;
                self.save_user_prefs();
            }
            UiAction::ToggleLowPower => {
                self.prefs.low_power_opaque = !self.prefs.low_power_opaque;
                self.save_user_prefs();
            }
            UiAction::ToggleReducedMotion => {
                self.prefs.reduced_motion = !self.prefs.reduced_motion;
                self.save_user_prefs();
            }
            UiAction::ToggleDevOverlay => {
                self.dev_overlay_open = !self.dev_overlay_open;
                self.prefs.dev_overlay_enabled = self.dev_overlay_open;
                self.save_user_prefs();
            }
            UiAction::ToggleFlyout => {
                self.flyout_open = !self.flyout_open;
            }
            UiAction::FlyoutTogglePin => self.flyout_pinned = !self.flyout_pinned,
            UiAction::FlyoutClose => self.flyout_open = false,
            UiAction::ToggleRealTime => {
                self.config.real_time_protection_enabled =
                    !self.config.real_time_protection_enabled;
                let _ = self.config_store.save(&self.config);
                let _ = self.ipc_client.send(
                    &IpcRequest {
                        action: "ToggleRealTime".into(),
                        target_path: None,
                        payload_json: None,
                    },
                    300,
                );
                self.refresh_service_telemetry();
            }
            UiAction::QuickScanDownloads => {
                let dl = MinimalAdPaths::user_profile().join("Downloads");
                self.ensure_local_antivirus();
                if let Some(eng) = self.local_engine.clone() {
                    let cfg = self.config.clone();
                    let tx = self.bg_tx.clone();
                    let nh = self.notify_hwnd;
                    self.status_footer = format!("Scanning {}...", dl.display());
                    let _ = std::thread::Builder::new()
                        .name("mad-quick-scan".into())
                        .spawn(move || {
                            let sum = eng.scan_directory(&dl, &cfg);
                            let status = format!(
                                "Scanned {} files in {:.0} ms ({} threats, {} cache hits)",
                                sum.total_evaluated,
                                sum.elapsed_milliseconds,
                                sum.threat_count,
                                sum.cache_hit_count
                            );
                            post_bg(
                                &tx,
                                nh,
                                BgEvent::QuickScanComplete {
                                    results: sum.sample_results,
                                    status,
                                },
                            );
                        });
                }
            }
            UiAction::UpdateSignatures => {
                self.ensure_local_antivirus();
                if let Some(eng) = self.local_engine.clone() {
                    let cfg = self.config.clone();
                    let tx = self.bg_tx.clone();
                    let nh = self.notify_hwnd;
                    self.status_footer = "Updating signature database...".to_string();
                    let _ = std::thread::Builder::new()
                        .name("mad-sig-update".into())
                        .spawn(move || {
                            let upd = SignatureUpdater::new(Arc::clone(eng.builtin()));
                            let res = upd.update(&cfg);
                            post_bg(
                                &tx,
                                nh,
                                BgEvent::SignatureUpdateComplete {
                                    status: res.message,
                                },
                            );
                        });
                }
            }
            UiAction::ClearScanCache => {
                self.ensure_local_antivirus();
                if let Some(eng) = &self.local_engine {
                    eng.cache().clear();
                    let _ = eng.cache().save();
                }
                self.status_footer = "Scan cache cleared.".to_string();
                self.spawn_refresh_service_telemetry();
            }
            UiAction::RefreshAll => {
                let tx = self.bg_tx.clone();
                let nh = self.notify_hwnd;
                self.status_footer = "Refreshing system status...".to_string();
                self.spawn_refresh_service_telemetry();
                let _ = std::thread::Builder::new()
                    .name("mad-refresh".into())
                    .spawn(move || {
                        let volumes = list_volumes();
                        let wsc = WscComplianceInspector::inspect();
                        let def_opt = DefenderOptimizer::query_current_state();
                        let status = format!("Refreshed • SIMD: {:?}", detect_simd_capability());
                        post_bg(
                            &tx,
                            nh,
                            BgEvent::RefreshAllComplete {
                                volumes,
                                wsc,
                                def_opt,
                                status,
                            },
                        );
                    });
            }
            UiAction::CheckUpdates => {
                let latest_lbl = self.language.get("UpdateLatest").to_string();
                let tx = self.bg_tx.clone();
                let nh = self.notify_hwnd;
                self.update_status = "Checking...".to_string();
                let _ = std::thread::Builder::new()
                    .name("mad-update-check".into())
                    .spawn(move || {
                        let cur = AppVersion::parse(minimalad_core::APP_VERSION)
                            .unwrap_or(AppVersion(2, 0, 0, 0));
                        let ev = match minimalad_update::check_for_update(&cur) {
                            Ok(Some(rel)) => BgEvent::UpdateCheckComplete {
                                status: format!("Update to v{}", rel.version.format_short()),
                                release: Some(rel),
                                footer: None,
                            },
                            Ok(None) => BgEvent::UpdateCheckComplete {
                                status: latest_lbl,
                                release: None,
                                footer: None,
                            },
                            Err(e) => BgEvent::UpdateCheckComplete {
                                status: "Update check offline".to_string(),
                                release: None,
                                footer: Some(format!("Update check: {e}")),
                            },
                        };
                        post_bg(&tx, nh, ev);
                    });
            }
            UiAction::ScanDiskVolume(path) => {
                if self.disk_scanning {
                    self.disk_control.cancel();
                }
                let target = if path.is_empty() {
                    MinimalAdPaths::user_profile()
                        .to_string_lossy()
                        .into_owned()
                } else {
                    path
                };
                self.disk_control = Arc::new(ScanControl::default());
                self.disk_scanning = true;
                self.disk_scan_files = 0;
                self.disk_scan_bytes = 0;
                self.status_footer = format!("Scanning {target} in background...");
                let ctrl = Arc::clone(&self.disk_control);
                let tx = self.bg_tx.clone();
                let nh = self.notify_hwnd;
                let _ = std::thread::Builder::new()
                    .name("mad-disk-scan".into())
                    .spawn(move || {
                        let last_emit = std::sync::Mutex::new(Instant::now());
                        let tx_p = tx.clone();
                        let tree = DiskUsageScanner::scan(
                            &target,
                            ctrl,
                            Some(Arc::new(move |prog: minimalad_disk::DiskScanProgress| {
                                if let Ok(mut guard) = last_emit.lock()
                                    && guard.elapsed().as_millis() >= 180
                                {
                                    *guard = Instant::now();
                                    post_bg(
                                        &tx_p,
                                        nh,
                                        BgEvent::DiskProgress {
                                            files: prog.files,
                                            bytes: prog.allocated,
                                        },
                                    );
                                }
                            })),
                        );
                        post_bg(&tx, nh, BgEvent::DiskComplete(tree));
                    });
            }
            UiAction::CancelDiskScan => {
                if self.disk_scanning {
                    self.disk_control.cancel();
                    self.status_footer = "Cancelling disk scan...".to_string();
                }
            }
            UiAction::NavigateDiskFolder(id) => {
                if let Some(tree) = &self.disk_tree
                    && (id as usize) < tree.nodes.len()
                    && tree.nodes[id as usize].is_folder()
                {
                    self.disk_current_folder = id;
                    self.disk_file_types = tree.file_types(id);
                }
            }
            UiAction::DiskFolderUp => {
                if let Some(tree) = &self.disk_tree {
                    let parent = tree.nodes[self.disk_current_folder as usize].parent;
                    if parent != u32::MAX {
                        self.disk_current_folder = parent;
                        self.disk_file_types = tree.file_types(parent);
                    }
                }
            }
            UiAction::ToggleCleanupCat(cat) => {
                if !self.cleanup_selected.remove(&cat) {
                    self.cleanup_selected.insert(cat);
                }
            }
            UiAction::ScanCleanup => {
                if !self.cleanup_scanning {
                    self.spawn_cleanup_scan();
                }
            }
            UiAction::RunCleanup => {
                if !self.cleanup_scanning {
                    self.cleanup_scanning = true;
                    let selected = self.cleanup_selected.clone();
                    let tx = self.bg_tx.clone();
                    let nh = self.notify_hwnd;
                    self.status_footer = "Cleaning selected categories...".to_string();
                    let _ = std::thread::Builder::new()
                        .name("mad-cleanup-run".into())
                        .spawn(move || {
                            let cancel = AtomicBool::new(false);
                            let mut total_freed = 0u64;
                            let mut total_files = 0u64;
                            for cat in CleanupCategory::ALL {
                                if selected.contains(&cat) && !cat.needs_admin() {
                                    let r = run_category(cat, true, &cancel);
                                    total_freed += r.bytes;
                                    total_files += r.files;
                                }
                            }
                            let results: Vec<CleanupResult> = CleanupCategory::ALL
                                .into_iter()
                                .map(|c| run_category(c, false, &cancel))
                                .collect();
                            post_bg(
                                &tx,
                                nh,
                                BgEvent::CleanupComplete {
                                    results,
                                    status: Some(format!(
                                        "Cleaned {total_files} files ({})",
                                        minimalad_core::format::format_bytes(total_freed)
                                    )),
                                },
                            );
                        });
                }
            }
            UiAction::RefreshStartup => {
                if !self.startup_scanning {
                    self.spawn_startup_scan();
                }
            }
            UiAction::ToggleStartupFilterEnabled => {
                self.startup_enabled_only = !self.startup_enabled_only;
            }
            UiAction::ToggleStartupFilterWinTasks => {
                self.startup_hide_windows_tasks = !self.startup_hide_windows_tasks;
            }
            UiAction::ToggleStartupItem(idx) => {
                if let Some(item) = self.startup_items.get_mut(idx)
                    && let Some(spec) = &item.switch
                    && item.can_switch()
                {
                    let next_on = item.state != minimalad_startup::StartupState::Enabled;
                    match minimalad_startup::apply_startup_switch(spec, next_on) {
                        Ok(()) => {
                            item.state = if next_on {
                                minimalad_startup::StartupState::Enabled
                            } else {
                                minimalad_startup::StartupState::Disabled
                            };
                            self.status_footer = format!(
                                "{} {}",
                                if next_on { "Enabled" } else { "Disabled" },
                                item.name
                            );
                        }
                        Err(e) => self.status_footer = e,
                    }
                }
            }
            UiAction::TakeScreenshot => {
                self.pending_capture_overlay = true;
            }
            UiAction::RunOcrOnLastCapture => {
                if let Some(frame) = self.last_capture.clone() {
                    self.spawn_ocr_for_frame(frame);
                }
            }
            UiAction::CopyLastCapture => {
                if let Some(frame) = &self.last_capture {
                    let final_img = minimalad_capture::render_annotations_onto_bgra(
                        frame,
                        self.undo_history.items(),
                    );
                    match minimalad_capture::copy_bgra_to_clipboard(&final_img) {
                        Ok(()) => self.status_footer = "Copied screenshot to clipboard".to_string(),
                        Err(e) => self.status_footer = e,
                    }
                }
            }
            UiAction::SaveLastCapturePng | UiAction::SaveLastCapturePdf => {
                if let Some(frame) = &self.last_capture {
                    let desktop = MinimalAdPaths::user_profile().join("Desktop");
                    let ts = minimalad_core::format::format_timestamp_filename();
                    let final_img = minimalad_capture::render_annotations_onto_bgra(
                        frame,
                        self.undo_history.items(),
                    );
                    if action == UiAction::SaveLastCapturePng {
                        let p = desktop.join(format!("MinimalAD_{ts}.png"));
                        match minimalad_capture::save_bgra_as_image(&final_img, &p) {
                            Ok(()) => self.status_footer = format!("Saved {}", p.display()),
                            Err(e) => self.status_footer = e,
                        }
                    } else {
                        let p = desktop.join(format!("MinimalAD_{ts}.pdf"));
                        match minimalad_capture::write_bgra_pdf(
                            &final_img.data,
                            final_img.width,
                            final_img.height,
                            &p,
                        ) {
                            Ok(pgs) => {
                                self.status_footer =
                                    format!("Saved {pgs}-page PDF: {}", p.display())
                            }
                            Err(e) => self.status_footer = e,
                        }
                    }
                }
            }
            UiAction::SelectAnnotationTool(t) => self.active_tool = t,
            UiAction::UndoAnnotation => {
                self.undo_history.undo();
            }
            UiAction::RedoAnnotation => {
                self.undo_history.redo();
            }
            UiAction::ToggleRecording => {
                self.recording_active = !self.recording_active;
                if self.recording_active {
                    self.recording_started = Some(Instant::now());
                    self.status_footer = format!(
                        "Recording screen ({} FPS, H.264 Hardware + WASAPI Loopback)",
                        self.recording_fps
                    );
                } else {
                    self.recording_started = None;
                    self.status_footer = "Screen recording stopped and saved.".to_string();
                }
            }
            UiAction::ToggleRecordingFps => {
                self.recording_fps = if self.recording_fps == 30 { 60 } else { 30 };
                self.prefs.recording_fps = self.recording_fps;
                self.save_user_prefs();
            }
            UiAction::ToggleRecordingAudio => {
                self.recording_audio_enabled = !self.recording_audio_enabled;
            }
            UiAction::CycleMouseEffect => {
                self.recording_mouse_effect = self.recording_mouse_effect.next();
                self.prefs.recording_mouse_effect =
                    self.recording_mouse_effect.as_str().to_string();
                self.save_user_prefs();
            }
            UiAction::ToggleTaskbarEnabled => {
                self.config.performance_monitor.enabled = !self.config.performance_monitor.enabled;
                let _ = self.config_store.save(&self.config);
            }
            UiAction::CycleTaskbarMode => {
                self.config.performance_monitor.display_mode =
                    match self.config.performance_monitor.display_mode {
                        TaskbarDisplayMode::Compact => TaskbarDisplayMode::Standard,
                        TaskbarDisplayMode::Standard => TaskbarDisplayMode::Graph,
                        TaskbarDisplayMode::Graph => TaskbarDisplayMode::Compact,
                    };
                let _ = self.config_store.save(&self.config);
            }
            UiAction::CycleTaskbarPlacement => {
                self.config.performance_monitor.placement_mode =
                    match self.config.performance_monitor.placement_mode {
                        TaskbarPlacementMode::TaskbarEmbedded => {
                            TaskbarPlacementMode::FloatingDocked
                        }
                        TaskbarPlacementMode::FloatingDocked => TaskbarPlacementMode::TrayOnly,
                        TaskbarPlacementMode::TrayOnly => TaskbarPlacementMode::TaskbarEmbedded,
                    };
                let _ = self.config_store.save(&self.config);
            }
            UiAction::CycleRefreshInterval => {
                self.config.performance_monitor.refresh_interval_ms =
                    match self.config.performance_monitor.refresh_interval_ms {
                        500 => 1000,
                        1000 => 2000,
                        2000 => 5000,
                        _ => 500,
                    };
                let _ = self.config_store.save(&self.config);
            }
            UiAction::ExportPerfCsv => {
                let p = MinimalAdPaths::user_profile().join("Desktop").join(format!(
                    "MinimalAD_Perf_{}.csv",
                    minimalad_core::format::format_timestamp_filename()
                ));
                match self.history.export_csv(&p, self.history_range) {
                    Ok(n) => self.status_footer = format!("Exported {n} rows to {}", p.display()),
                    Err(e) => self.status_footer = e.to_string(),
                }
            }
            UiAction::OpenTaskManager => {
                let _ = std::process::Command::new("taskmgr.exe").spawn();
            }
            UiAction::OpenDefenderSettings => {
                minimalad_win32::process::open_shell_uri("windowsdefender://threatsettings/");
            }
            UiAction::ApplyDefenderCap5 => {
                let script = DefenderOptimizer::build_apply_script(5, true, &self.config);
                let tmp = std::env::temp_dir().join("minimalad-cap5.ps1");
                if std::fs::write(&tmp, script).is_ok() {
                    let args = format!(
                        "-NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File \"{}\"",
                        tmp.display()
                    );
                    let _ =
                        minimalad_win32::process::shell_execute_elevated("powershell.exe", &args);
                }
            }
            UiAction::RestoreDefenderDefaults => {
                let script = DefenderOptimizer::build_restore_defaults_script(&self.config);
                let tmp = std::env::temp_dir().join("minimalad-restore-def.ps1");
                if std::fs::write(&tmp, script).is_ok() {
                    let args = format!(
                        "-NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File \"{}\"",
                        tmp.display()
                    );
                    let _ =
                        minimalad_win32::process::shell_execute_elevated("powershell.exe", &args);
                }
            }
            UiAction::InstallerToggleService => self.installer_service = !self.installer_service,
            UiAction::InstallerToggleAutostart => {
                self.installer_autostart = !self.installer_autostart
            }
            UiAction::InstallerStartInstall => {
                let plan = minimalad_installer::InstallPlan {
                    install_dir: PathBuf::from(&self.installer_path),
                    install_service: self.installer_service,
                    autostart: self.installer_autostart,
                    silent: false,
                };
                self.installer_progress = 0.5;
                match minimalad_installer::execute_install(&plan, crate::EMBEDDED_SERVICE_EXE) {
                    Ok(()) => {
                        self.installer_progress = 1.0;
                        self.installer_status = self.language.get("InstallerSuccess").to_string();
                    }
                    Err(e) => {
                        self.installer_progress = 0.0;
                        self.installer_status = e;
                    }
                }
            }
            UiAction::InstallerRunPortable => {
                self.installer_status = "Launching in Portable Mode...".to_string();
            }
            UiAction::DevOverlayCollapse => {
                self.dev_overlay_collapsed = !self.dev_overlay_collapsed;
            }
            UiAction::DevOverlayClose => {
                self.dev_overlay_open = false;
                self.prefs.dev_overlay_enabled = false;
                self.save_user_prefs();
            }
            UiAction::OpenMainDashboard => {
                self.pending_open_dashboard = true;
            }
            UiAction::DevOverlayExportCsv => {
                let p = MinimalAdPaths::user_profile()
                    .join("Desktop")
                    .join("MinimalAD_DevMetrics.csv");
                let body = format!(
                    "{}\n{}\n",
                    DevOverlayMetrics::csv_header(),
                    self.dev_metrics.to_csv_row()
                );
                let _ = std::fs::write(&p, body);
                self.status_footer = format!("Exported {}", p.display());
            }
            UiAction::DevOverlayExportJson => {
                let p = MinimalAdPaths::user_profile()
                    .join("Desktop")
                    .join("MinimalAD_DevMetrics.json");
                if let Ok(json) = serde_json::to_string_pretty(&self.dev_metrics) {
                    let _ = std::fs::write(&p, json);
                    self.status_footer = format!("Exported {}", p.display());
                }
            }
        }
    }

    fn spawn_cleanup_scan(&mut self) {
        self.cleanup_scanning = true;
        self.status_footer = "Scanning cleanup categories in background...".to_string();
        let tx = self.bg_tx.clone();
        let nh = self.notify_hwnd;
        let _ = std::thread::Builder::new()
            .name("mad-cleanup-scan".into())
            .spawn(move || {
                let cancel = AtomicBool::new(false);
                let results: Vec<CleanupResult> = CleanupCategory::ALL
                    .into_iter()
                    .map(|c| run_category(c, false, &cancel))
                    .collect();
                post_bg(
                    &tx,
                    nh,
                    BgEvent::CleanupComplete {
                        results,
                        status: Some("Cleanup scan complete".to_string()),
                    },
                );
            });
    }

    fn spawn_startup_scan(&mut self) {
        self.startup_scanning = true;
        self.status_footer = "Scanning startup items & verifying signatures...".to_string();
        let tx = self.bg_tx.clone();
        let nh = self.notify_hwnd;
        let _ = std::thread::Builder::new()
            .name("mad-startup-scan".into())
            .spawn(move || {
                let items = read_startup_inventory();
                post_bg(&tx, nh, BgEvent::StartupComplete(items));
            });
    }

    /// Synchronous helper used solely by offline `--capture-ui-screenshots` QA.
    pub fn load_qa_sync_data(&mut self) {
        self.startup_items = read_startup_inventory();
        self.startup_loaded = true;
        let cancel = AtomicBool::new(false);
        self.cleanup_results = CleanupCategory::ALL
            .into_iter()
            .map(|c| run_category(c, false, &cancel))
            .collect();
        if let Ok(cwd) = std::env::current_dir() {
            let tree = DiskUsageScanner::scan::<fn(minimalad_disk::DiskScanProgress)>(
                &cwd.to_string_lossy(),
                Arc::new(ScanControl::default()),
                None,
            );
            self.disk_current_folder = 0;
            self.disk_file_types = tree.file_types(0);
            self.disk_tree = Some(tree);
        }
    }
}
