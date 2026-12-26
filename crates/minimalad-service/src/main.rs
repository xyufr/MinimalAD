//! MinimalAD Native Windows Service (`MinimalAD.Service.exe`)
//! Ultra-low resident memory (target <= 5 MB private bytes) and ~0% idle CPU.

use minimalad_antivirus::{
    BuiltinClamFormatEngine, CompositeAntivirusEngine, DefenderOptimizer, FileScanCache,
    QuarantineManager, RealTimeMonitor, ScanResult, ScanVerdict, ServiceTelemetrySnapshot,
    SignatureUpdater, WscComplianceInspector,
};
use minimalad_core::config::{ConfigStore, MinimalAdConfig};
use minimalad_core::paths::MinimalAdPaths;
use minimalad_core::{PIPE_NAME, SERVICE_NAME};
use minimalad_ipc::{IpcRequest, IpcResponse, run_pipe_server};
use minimalad_win32::process::sample_self_process;
use parking_lot::Mutex;
use std::collections::VecDeque;
use std::ffi::OsString;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use windows_service::service::{
    ServiceControl, ServiceControlAccept, ServiceExitCode, ServiceState, ServiceStatus, ServiceType,
};
use windows_service::service_control_handler::{self, ServiceControlHandlerResult};
use windows_service::{define_windows_service, service_dispatcher};

define_windows_service!(ffi_service_main, windows_service_main);

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--console") {
        let stop = Arc::new(AtomicBool::new(false));
        run_service_runtime(stop);
        return;
    }

    if service_dispatcher::start(SERVICE_NAME, ffi_service_main).is_err() {
        // Fallback when launched interactively for diagnostics
        let stop = Arc::new(AtomicBool::new(false));
        run_service_runtime(stop);
    }
}

fn windows_service_main(_arguments: Vec<OsString>) {
    let stop = Arc::new(AtomicBool::new(false));
    let stop_handler = Arc::clone(&stop);

    let status_handle =
        match service_control_handler::register(SERVICE_NAME, move |control_event| {
            match control_event {
                ServiceControl::Stop | ServiceControl::Shutdown => {
                    stop_handler.store(true, Ordering::SeqCst);
                    ServiceControlHandlerResult::NoError
                }
                ServiceControl::Interrogate => ServiceControlHandlerResult::NoError,
                _ => ServiceControlHandlerResult::NotImplemented,
            }
        }) {
            Ok(h) => h,
            Err(_) => return,
        };

    let _ = status_handle.set_service_status(ServiceStatus {
        service_type: ServiceType::OWN_PROCESS,
        current_state: ServiceState::Running,
        controls_accepted: ServiceControlAccept::STOP | ServiceControlAccept::SHUTDOWN,
        exit_code: ServiceExitCode::Win32(0),
        checkpoint: 0,
        wait_hint: Duration::default(),
        process_id: None,
    });

    run_service_runtime(stop);

    let _ = status_handle.set_service_status(ServiceStatus {
        service_type: ServiceType::OWN_PROCESS,
        current_state: ServiceState::Stopped,
        controls_accepted: ServiceControlAccept::empty(),
        exit_code: ServiceExitCode::Win32(0),
        checkpoint: 0,
        wait_hint: Duration::default(),
        process_id: None,
    });
}

struct ServiceRuntime {
    config_store: ConfigStore,
    engine: Arc<CompositeAntivirusEngine>,
    quarantine: Arc<QuarantineManager>,
    updater: SignatureUpdater,
    rt_monitor: RealTimeMonitor,
    recent_events: Mutex<VecDeque<ScanResult>>,
    cpu_state: Mutex<(Instant, u64, f64)>,
}

impl ServiceRuntime {
    fn new(paths: &MinimalAdPaths) -> Arc<Self> {
        let _ = paths.ensure_dirs();
        seed_signatures_if_missing(&paths.signatures_dir());

        let config_store = ConfigStore::new(paths);
        let cfg = config_store.load();
        let builtin = Arc::new(BuiltinClamFormatEngine::new(paths.signatures_dir()));
        let cache = Arc::new(FileScanCache::load_or_new(
            paths.scan_cache_file(),
            cfg.max_scan_cache_entries,
        ));
        let engine = Arc::new(CompositeAntivirusEngine::new(
            Arc::clone(&builtin),
            cache,
            &paths.data_root,
            &cfg.clam_av_directory,
        ));
        let quarantine = Arc::new(QuarantineManager::new(paths.quarantine_dir()));
        let updater = SignatureUpdater::new(builtin);
        let rt_monitor = RealTimeMonitor::new(Arc::clone(&engine), Arc::clone(&quarantine));
        let self_snap = sample_self_process();

        Arc::new(Self {
            config_store,
            engine,
            quarantine,
            updater,
            rt_monitor,
            recent_events: Mutex::new(VecDeque::with_capacity(100)),
            cpu_state: Mutex::new((Instant::now(), self_snap.cpu_time_100ns, 0.0)),
        })
    }

    fn record_event(&self, res: ScanResult) {
        if res.engine_name == "DevOptimizationFilter" {
            return;
        }
        let mut q = self.recent_events.lock();
        if q.len() >= 100 {
            q.pop_back();
        }
        q.push_front(res);
    }

    fn start_realtime(self: &Arc<Self>, cfg: MinimalAdConfig) {
        let rt_self = Arc::clone(self);
        self.rt_monitor.start(
            cfg,
            Some(Arc::new(move |res, _quarantined| {
                rt_self.record_event(res);
            })),
        );
    }

    fn telemetry(&self) -> ServiceTelemetrySnapshot {
        let cfg = self.config_store.load();
        let snap = sample_self_process();
        let cpu_pct = {
            let mut st = self.cpu_state.lock();
            let dt = st.0.elapsed().as_secs_f64();
            if dt >= 0.25 {
                let dcpu = snap.cpu_time_100ns.saturating_sub(st.1) as f64 * 1e-7;
                let cpus = std::thread::available_parallelism()
                    .map(|n| n.get() as f64)
                    .unwrap_or(4.0);
                let pct = ((dcpu / (dt * cpus)) * 100.0).clamp(0.0, 100.0);
                *st = (Instant::now(), snap.cpu_time_100ns, pct);
                pct
            } else {
                st.2
            }
        };
        let recent: Vec<ScanResult> = self.recent_events.lock().iter().take(50).cloned().collect();
        ServiceTelemetrySnapshot {
            service_connected: true,
            real_time_protection_running: self.rt_monitor.is_running(),
            active_engine: self.engine.active_engine_name(cfg.engine_mode).to_string(),
            external_clam_av_available: self.engine.external_available(),
            database_info: self.engine.builtin().database().info().clone(),
            total_files_scanned: self.engine.total_scanned(),
            total_threats_detected: self.engine.total_threats(),
            total_dev_optimization_skipped: self.engine.total_dev_skipped(),
            scan_cache_count: self.engine.cache().len(),
            scan_cache_hits: self.engine.cache().hits(),
            scan_cache_misses: self.engine.cache().misses(),
            quarantine_count: self.quarantine.list_items().len(),
            service_cpu_percent: cpu_pct,
            service_working_set_mb: snap.working_set_bytes as f64 / (1024.0 * 1024.0),
            service_private_memory_mb: snap.private_bytes as f64 / (1024.0 * 1024.0),
            active_watched_directories: self.rt_monitor.watched_directory_count(),
            recent_events: recent,
        }
    }

    fn handle_ipc(self: &Arc<Self>, req: IpcRequest) -> IpcResponse {
        match req.action.as_str() {
            "GetTelemetry" => IpcResponse::ok_json(&self.telemetry()),
            "GetConfig" => IpcResponse::ok_json(&self.config_store.load()),
            "SaveConfig" => {
                let Some(json) = req.payload_json else {
                    return IpcResponse::err("Missing PayloadJson");
                };
                match serde_json::from_str::<MinimalAdConfig>(&json) {
                    Ok(cfg) => {
                        if let Err(e) = self.config_store.save(&cfg) {
                            return IpcResponse::err(format!("SaveConfig failed: {e}"));
                        }
                        self.engine.refresh_external(&cfg.clam_av_directory);
                        self.engine.builtin().reload();
                        self.start_realtime(cfg.clone());
                        IpcResponse::ok_json(&cfg)
                    }
                    Err(e) => IpcResponse::err(format!("Invalid config JSON: {e}")),
                }
            }
            "ToggleRealTime" => {
                let mut cfg = self.config_store.load();
                cfg.real_time_protection_enabled = !cfg.real_time_protection_enabled;
                let _ = self.config_store.save(&cfg);
                if cfg.real_time_protection_enabled {
                    self.start_realtime(cfg);
                } else {
                    self.rt_monitor.stop();
                }
                IpcResponse::ok_json(&self.telemetry())
            }
            "ScanFile" => {
                let Some(path) = req.target_path else {
                    return IpcResponse::err("Missing TargetPath");
                };
                let cfg = self.config_store.load();
                let res = self.engine.scan_file(Path::new(&path), &cfg, false, false);
                if res.verdict == ScanVerdict::MalwareDetected && cfg.auto_quarantine_threats {
                    let threat = res.threat_name.as_deref().unwrap_or("Malware.Detected");
                    if self
                        .quarantine
                        .quarantine_file(Path::new(&path), threat)
                        .is_ok()
                    {
                        self.engine.cache().invalidate(&path);
                    }
                }
                let _ = self.engine.cache().save();
                self.record_event(res.clone());
                IpcResponse::ok_json(&res)
            }
            "ScanDirectory" => {
                let Some(dir) = req.target_path else {
                    return IpcResponse::err("Missing TargetPath");
                };
                let cfg = self.config_store.load();
                let summary = self.engine.scan_directory(Path::new(&dir), &cfg);
                for threat in &summary.threats {
                    if cfg.auto_quarantine_threats {
                        let name = threat.threat_name.as_deref().unwrap_or("Malware.Detected");
                        if self
                            .quarantine
                            .quarantine_file(Path::new(&threat.file_path), name)
                            .is_ok()
                        {
                            self.engine.cache().invalidate(&threat.file_path);
                        }
                    }
                    self.record_event(threat.clone());
                }
                IpcResponse::ok_json(&summary)
            }
            "UpdateSignatures" => {
                let cfg = self.config_store.load();
                IpcResponse::ok_json(&self.updater.update(&cfg))
            }
            "ImportSignatureFile" => {
                let Some(path) = req.target_path else {
                    return IpcResponse::err("Missing TargetPath");
                };
                IpcResponse::ok_json(&self.updater.import_local_signature_file(Path::new(&path)))
            }
            "ClearScanCache" => {
                self.engine.cache().clear();
                let _ = self.engine.cache().save();
                IpcResponse::ok_json(&true)
            }
            "ListQuarantine" => IpcResponse::ok_json(&self.quarantine.list_items()),
            "RestoreQuarantine" => {
                let Some(id) = req.target_path else {
                    return IpcResponse::err("Missing quarantine ID");
                };
                match self.quarantine.restore(&id, None) {
                    Ok(ok) => IpcResponse::ok_json(&ok),
                    Err(e) => IpcResponse::err(format!("Restore failed: {e}")),
                }
            }
            "DeleteQuarantine" => {
                let Some(id) = req.target_path else {
                    return IpcResponse::err("Missing quarantine ID");
                };
                match self.quarantine.delete(&id) {
                    Ok(ok) => IpcResponse::ok_json(&ok),
                    Err(e) => IpcResponse::err(format!("Delete failed: {e}")),
                }
            }
            "InspectWsc" => IpcResponse::ok_json(&WscComplianceInspector::inspect()),
            "GetDefenderOptimizationState" => {
                IpcResponse::ok_json(&DefenderOptimizer::query_current_state())
            }
            other => IpcResponse::err(format!("Unknown action: {other}")),
        }
    }
}

fn run_service_runtime(stop: Arc<AtomicBool>) {
    let paths = MinimalAdPaths::standard();
    let rt = ServiceRuntime::new(&paths);
    let cfg = rt.config_store.load();
    if cfg.real_time_protection_enabled {
        rt.start_realtime(cfg);
    }

    // Periodic signature auto-update thread (low-overhead sleep, 0% CPU when idle)
    let rt_upd = Arc::clone(&rt);
    let stop_upd = Arc::clone(&stop);
    let upd_thread = std::thread::Builder::new()
        .name("mad-sig-update".to_string())
        .spawn(move || {
            let mut slept_secs = 0u64;
            while !stop_upd.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_secs(5));
                slept_secs += 5;
                let hours = rt_upd.config_store.load().auto_update_interval_hours;
                if hours > 0 {
                    let target_secs = (hours.clamp(1, 168) as u64) * 3600;
                    if slept_secs >= target_secs {
                        slept_secs = 0;
                        let cfg = rt_upd.config_store.load();
                        let _ = rt_upd.updater.update(&cfg);
                        let _ = rt_upd.engine.cache().save();
                    }
                }
            }
        });

    let rt_ipc = Arc::clone(&rt);
    let _ = run_pipe_server(
        PIPE_NAME,
        Arc::clone(&stop),
        Arc::new(move |req| rt_ipc.handle_ipc(req)),
    );

    rt.rt_monitor.stop();
    let _ = rt.engine.cache().save();
    if let Ok(t) = upd_thread {
        let _ = t.join();
    }
}

fn seed_signatures_if_missing(dest: &Path) {
    let has_sig = std::fs::read_dir(dest)
        .ok()
        .into_iter()
        .flatten()
        .flatten()
        .any(|e| {
            let n = e.file_name().to_string_lossy().to_ascii_lowercase();
            n.ends_with(".hsb") || n.ends_with(".cvd")
        });
    if has_sig {
        return;
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let seed_dir = dir.join("signatures");
        if seed_dir.is_dir()
            && let Ok(entries) = std::fs::read_dir(&seed_dir)
        {
            let _ = std::fs::create_dir_all(dest);
            for entry in entries.flatten() {
                if entry.path().is_file() {
                    let _ = std::fs::copy(entry.path(), dest.join(entry.file_name()));
                }
            }
        }
    }
}
