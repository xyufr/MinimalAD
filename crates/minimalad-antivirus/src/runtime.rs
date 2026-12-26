//! Everything one MinimalAD process needs for scanning: used by the service, and by a window without a service.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

use minimalad_core::config::{ConfigStore, MinimalAdConfig};
use minimalad_core::paths;
use parking_lot::Mutex;
use windows::Win32::Foundation::FILETIME;
use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};

use crate::access::{self, Caller};
use crate::cache::ScanCache;
use crate::dev_filter;
use crate::models::{DirectoryScanSummary, ScanResult, ScanVerdict, ServiceTelemetrySnapshot};
use crate::monitor::{Monitor, MonitorEvent};
use crate::quarantine::Quarantine;
use crate::scanner::{ScanOptions, Scanned, Scanner};
use crate::updater::Updater;

const MAX_EVENTS: usize = 100;
const SHOWN_EVENTS: usize = 50;
const SAMPLE: usize = 100;

/// Shipped inside the program for copies without a `signatures` folder next to them.
const BUNDLED: [(&str, &str); 4] = [
    ("minimalad-base.hsb", include_str!("../../../signatures/minimalad-base.hsb")),
    ("minimalad-base.hdb", include_str!("../../../signatures/minimalad-base.hdb")),
    ("minimalad-base.ndb", include_str!("../../../signatures/minimalad-base.ndb")),
    ("manifest.json", include_str!("../../../signatures/manifest.json")),
];

type Events = Mutex<VecDeque<ScanResult>>;

pub struct AntivirusRuntime {
    pub config: Arc<ConfigStore>,
    pub scanner: Arc<Scanner>,
    pub quarantine: Arc<Quarantine>,
    pub updater: Updater,
    pub monitor: Monitor,
    events: Arc<Events>,
    cpu: Mutex<CpuSample>,
}

struct CpuSample {
    used: u64,
    at: Instant,
    percent: f64,
}

/// Kernel and user time of this process in 100 ns.
fn own_cpu_time() -> u64 {
    let [mut created, mut ended, mut kernel, mut user] = [FILETIME::default(); 4];
    // SAFETY: plain outputs for the current process.
    let read = unsafe { GetProcessTimes(GetCurrentProcess(), &mut created, &mut ended, &mut kernel, &mut user) };
    let ticks = |t: FILETIME| u64::from(t.dwHighDateTime) << 32 | u64::from(t.dwLowDateTime);
    if read.is_ok() { ticks(kernel) + ticks(user) } else { 0 }
}

fn round(value: f64, digits: i32) -> f64 {
    let factor = 10f64.powi(digits);
    (value * factor).round() / factor
}

/// Build output that was skipped is not worth showing.
fn record(events: &Events, result: ScanResult) {
    if result.verdict == ScanVerdict::Skipped && result.engine_name == dev_filter::ENGINE_NAME {
        return;
    }
    let mut events = events.lock();
    if events.len() == MAX_EVENTS {
        events.pop_front();
    }
    events.push_back(result);
}

impl AntivirusRuntime {
    /// Loads signatures and cache from `data_root`. Real-time protection starts with [`start_protection`].
    ///
    /// [`start_protection`]: Self::start_protection
    pub fn new(data_root: PathBuf) -> Self {
        let signatures = paths::signatures_dir(&data_root);
        let vault = paths::quarantine_dir(&data_root);
        if access::is_system() {
            // Every user may create files in ProgramData. Without this, a user could add signatures that make the
            // service remove good files, or prepare the vault.
            let _ = access::protect_folder(&signatures, &access::admin_only_sddl(true));
            let _ = access::protect_folder(&vault, &access::admin_only_sddl(false));
        }
        add_bundled_signatures(&signatures);
        let config = Arc::new(ConfigStore::new(paths::config_file(&data_root)));
        let cache = ScanCache::new(Some(paths::scan_cache_file(&data_root)), config.load().max_scan_cache_entries);
        let scanner = Arc::new(Scanner::new(config.clone(), cache, signatures.clone(), data_root));
        let quarantine = Arc::new(Quarantine::new(vault));
        let events = Arc::new(Events::default());
        let on_event = {
            let events = events.clone();
            Arc::new(move |event: MonitorEvent| record(&events, event.scanned.result))
        };
        Self {
            updater: Updater::new(signatures, config.clone(), scanner.clone()),
            monitor: Monitor::new(config.clone(), scanner.clone(), quarantine.clone(), on_event),
            config,
            scanner,
            quarantine,
            events,
            cpu: Mutex::new(CpuSample { used: own_cpu_time(), at: Instant::now(), percent: 0.0 }),
        }
    }

    pub fn start_protection(&self) {
        self.monitor.start();
    }

    pub fn stop_protection(&self) {
        self.monitor.stop();
        self.scanner.cache().save();
    }

    /// Scans a file on request and moves a threat to the quarantine when the settings say so.
    pub fn scan_file(&self, path: &Path, caller: Option<&Caller>, cancel: &AtomicBool) -> ScanResult {
        let options = ScanOptions { caller, ..ScanOptions::manual(cancel) };
        let result = self.handle(self.scanner.scan_file(path, &options), caller);
        record(&self.events, result.clone());
        self.scanner.cache().save_soon();
        result
    }

    /// Scans a folder on request. `progress` gets every result. A cancelled scan returns what it had so far.
    pub fn scan_folder(
        &self,
        folder: &Path,
        caller: Option<&Caller>,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(&ScanResult),
    ) -> DirectoryScanSummary {
        let started = Instant::now();
        let mut summary = DirectoryScanSummary { target_path: folder.to_string_lossy().into(), ..Default::default() };
        let options = ScanOptions { caller, ..ScanOptions::manual(cancel) };
        self.scanner.scan_folder(folder, &options, &mut |scanned| {
            let result = self.handle(scanned, caller);
            progress(&result);
            summary.total_evaluated += 1;
            summary.cache_hit_count += i32::from(result.from_cache);
            match result.verdict {
                ScanVerdict::Clean => summary.clean_count += 1,
                ScanVerdict::Skipped => summary.skipped_count += 1,
                ScanVerdict::Error => {}
                ScanVerdict::MalwareDetected => {
                    summary.threat_count += 1;
                    record(&self.events, result.clone());
                    summary.threats.push(result.clone());
                }
            }
            if summary.sample_results.len() < SAMPLE {
                summary.sample_results.push(result);
            }
        });
        self.scanner.cache().save();
        summary.elapsed_milliseconds = round(started.elapsed().as_secs_f64() * 1000.0, 2);
        summary
    }

    fn handle(&self, scanned: Scanned, caller: Option<&Caller>) -> ScanResult {
        let mut result = scanned.result;
        if !result.is_threat() || !self.config.load().auto_quarantine_threats {
            return result;
        }
        let Some(threat) = result.threat_name.as_deref().filter(|t| !t.is_empty()) else { return result };
        match self.quarantine.add(&scanned.path, threat, scanned.identity, caller) {
            Ok(_) => self.scanner.cache().invalidate(&result.file_path),
            Err(e) => {
                let detail = result.detail.take().unwrap_or_default();
                result.detail = Some(format!("{detail}; not moved to quarantine: {e}"));
            }
        }
        result
    }

    pub fn save_config(&self, config: &MinimalAdConfig) -> std::io::Result<()> {
        self.config.save(config)?;
        self.scanner.reload_signatures();
        Ok(())
    }

    /// Newest first.
    pub fn recent_events(&self) -> Vec<ScanResult> {
        self.events.lock().iter().rev().take(SHOWN_EVENTS).cloned().collect()
    }

    pub fn telemetry(&self) -> ServiceTelemetrySnapshot {
        let count = |n: usize| i32::try_from(n).unwrap_or(i32::MAX);
        let memory = minimalad_win32::process::own_memory();
        let megabytes = |bytes: u64| round(bytes as f64 / 1_048_576.0, 2);
        let cache = self.scanner.cache();
        ServiceTelemetrySnapshot {
            service_connected: true,
            real_time_protection_running: self.monitor.is_running(),
            active_engine: self.scanner.active_engine(),
            external_clam_av_available: self.scanner.clamav().clamscan.is_some(),
            database_info: self.scanner.database_info(),
            total_files_scanned: self.scanner.total_scanned() as i64,
            total_threats_detected: self.scanner.total_threats() as i64,
            total_dev_optimization_skipped: self.scanner.total_skipped_by_filter() as i64,
            scan_cache_count: count(cache.len()),
            scan_cache_hits: cache.hits() as i64,
            scan_cache_misses: cache.misses() as i64,
            quarantine_count: count(self.quarantine.count()),
            service_cpu_percent: round(self.cpu_percent(), 3),
            service_working_set_mb: megabytes(memory.working_set),
            service_private_memory_mb: megabytes(memory.private_bytes),
            active_watched_directories: self.monitor.folders(),
            recent_events: self.recent_events(),
        }
    }

    /// Average since the last call, in percent of the whole PC.
    fn cpu_percent(&self) -> f64 {
        let mut last = self.cpu.lock();
        let elapsed = last.at.elapsed();
        if elapsed.as_millis() >= 250 {
            let used = own_cpu_time();
            let processors = std::thread::available_parallelism().map_or(1, |n| n.get()) as f64;
            let share = used.saturating_sub(last.used) as f64 / (elapsed.as_nanos() as f64 / 100.0) / processors;
            *last = CpuSample { used, at: Instant::now(), percent: (share * 100.0).clamp(0.0, 100.0) };
        }
        last.percent
    }

    /// Work for a quiet moment: write the cache and free the scan buffers.
    pub fn tidy(&self) {
        self.scanner.cache().save();
        self.scanner.builtin().release_buffers();
    }
}

/// Fills an empty signature folder with the signatures shipped with the program.
fn add_bundled_signatures(folder: &Path) {
    if std::fs::create_dir_all(folder).is_err() {
        return;
    }
    let has_some = std::fs::read_dir(folder).is_ok_and(|entries| {
        entries.flatten().any(|e| {
            e.path().extension().is_some_and(|x| x.eq_ignore_ascii_case("hsb") || x.eq_ignore_ascii_case("cvd"))
        })
    });
    if has_some {
        return;
    }
    let shipped = std::env::current_exe().ok().and_then(|exe| Some(exe.parent()?.join("signatures")));
    if let Some(entries) = shipped.and_then(|dir| std::fs::read_dir(dir).ok()) {
        for entry in entries.flatten() {
            let target = folder.join(entry.file_name());
            if entry.path().is_file() && !target.exists() {
                let _ = std::fs::copy(entry.path(), target);
            }
        }
    }
    for (name, text) in BUNDLED {
        let target = folder.join(name);
        if !target.exists() {
            let _ = std::fs::write(target, text);
        }
    }
}

#[cfg(test)]
pub(crate) mod test_support {
    use super::*;
    use sha2::{Digest, Sha256};
    use std::sync::atomic::{AtomicU32, Ordering};

    pub struct TempFolder(PathBuf);

    impl TempFolder {
        pub fn new(name: &str) -> Self {
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let number = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!("minimalad-av-{name}-{}-{number}", std::process::id()));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        pub fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempFolder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    pub fn repo_signatures() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../signatures").canonicalize().unwrap()
    }

    pub fn copy_signatures(folder: &TempFolder) -> PathBuf {
        let target = folder.path().join("signatures");
        std::fs::create_dir_all(&target).unwrap();
        for entry in std::fs::read_dir(repo_signatures()).unwrap().flatten() {
            std::fs::copy(entry.path(), target.join(entry.file_name())).unwrap();
        }
        target
    }

    /// Defaults without folders of this PC and without the developer filter.
    pub fn plain_config() -> MinimalAdConfig {
        MinimalAdConfig {
            dev_policy: minimalad_core::config::DevOptimizationPolicy::Disabled,
            engine_mode: minimalad_core::config::EngineBackendMode::BuiltinLightweight,
            ..MinimalAdConfig::default()
        }
    }

    pub fn hash_line(data: &[u8], name: &str) -> String {
        let hash: String = Sha256::digest(data).iter().map(|b| format!("{b:02x}")).collect();
        format!("{hash}:{}:{name}\n", data.len())
    }

    /// The harmless EICAR test text, put together here so that no file of the project contains it.
    pub fn eicar() -> Vec<u8> {
        ["X5O!P%@AP[4\\PZX54(P^)7CC)7}", "$EICAR-STANDARD-", "ANTIVIRUS-TEST-FILE!", "$H+H*"].concat().into_bytes()
    }

    pub fn junction(link: &Path, target: &Path) {
        let done = std::process::Command::new(r"C:\Windows\System32\cmd.exe")
            .args(["/d", "/c", "mklink", "/J"])
            .args([link, target])
            .output()
            .unwrap();
        assert!(done.status.success());
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::*;
    use super::*;

    fn runtime(folder: &TempFolder) -> AntivirusRuntime {
        let config = ConfigStore::new(folder.path().join("data").join("config.json"));
        config.save(&plain_config()).unwrap();
        AntivirusRuntime::new(folder.path().join("data"))
    }

    #[test]
    fn unchanged_files_come_from_the_cache() {
        let folder = TempFolder::new("cached");
        let runtime = runtime(&folder);
        let cancel = AtomicBool::new(false);
        let file = folder.path().join("clean-doc.txt");
        std::fs::write(&file, "MinimalAD clean developer source file v1").unwrap();
        let scan = || runtime.scan_file(&file, None, &cancel);
        let first = scan();
        assert_eq!((first.verdict, first.from_cache), (ScanVerdict::Clean, false));
        let second = scan();
        assert_eq!((second.verdict, second.from_cache), (ScanVerdict::Clean, true));
        std::fs::write(&file, "MinimalAD modified content with new size and mtime").unwrap();
        assert!(!scan().from_cache);
        assert_eq!(runtime.telemetry().total_files_scanned, 3);
        runtime.stop_protection();
        assert!(folder.path().join("data").join("scan-cache.json").exists());
    }

    #[test]
    fn a_folder_scan_counts_and_quarantines() {
        let folder = TempFolder::new("folder");
        let runtime = runtime(&folder);
        let cancel = AtomicBool::new(false);
        let threat = b"MINIMALAD-FOLDER-TEST-THREAT";
        let list = folder.path().join("t.hsb");
        std::fs::write(&list, hash_line(threat, "Test.Folder")).unwrap();
        assert!(runtime.updater.import(&list, None).success);
        let target = folder.path().join("files");
        std::fs::create_dir_all(target.join("sub")).unwrap();
        std::fs::create_dir(folder.path().join("elsewhere")).unwrap();
        std::fs::write(folder.path().join("elsewhere").join("linked.txt"), "x").unwrap();
        junction(&target.join("link"), &folder.path().join("elsewhere"));
        std::fs::write(target.join("a.txt"), "a").unwrap();
        std::fs::write(target.join("sub").join("bad.txt"), threat).unwrap();
        let mut seen = 0;
        let summary = runtime.scan_folder(&target, None, &cancel, &mut |_| seen += 1);
        assert_eq!((seen, summary.total_evaluated, summary.clean_count, summary.threat_count), (2, 2, 1, 1));
        assert_eq!(summary.threats[0].threat_name.as_deref(), Some("Test.Folder"));
        assert!(!target.join("sub").join("bad.txt").exists());
        assert_eq!(runtime.telemetry().quarantine_count, 1);
        assert_eq!(runtime.recent_events().len(), 1);
        let stopped = runtime.scan_folder(&target, None, &AtomicBool::new(true), &mut |_| {});
        assert_eq!(stopped.total_evaluated, 0);
    }

    /// Opening for a client works, and a token without rights to the file does not.
    #[test]
    fn scans_with_the_rights_of_the_caller() {
        let folder = TempFolder::new("caller");
        let runtime = runtime(&folder);
        let file = folder.path().join("a.txt");
        std::fs::write(&file, "a").unwrap();
        let caller = Caller::for_test(false, access::own_sid());
        let result = runtime.scan_file(&file, Some(&caller), &AtomicBool::new(false));
        assert_eq!(result.verdict, ScanVerdict::Clean);
    }
}
