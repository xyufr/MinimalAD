use crate::engine::CompositeAntivirusEngine;
use crate::models::{ScanResult, ScanVerdict};
use crate::quarantine::QuarantineManager;
use crossbeam_channel::{Receiver, Sender, bounded};
use minimalad_core::config::MinimalAdConfig;
use minimalad_win32::to_wide;
use parking_lot::Mutex;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ACTION_ADDED, FILE_ACTION_MODIFIED, FILE_ACTION_RENAMED_NEW_NAME,
    FILE_FLAG_BACKUP_SEMANTICS, FILE_LIST_DIRECTORY, FILE_NOTIFY_CHANGE_FILE_NAME,
    FILE_NOTIFY_CHANGE_LAST_WRITE, FILE_NOTIFY_CHANGE_SIZE, FILE_NOTIFY_INFORMATION,
    FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING, ReadDirectoryChangesW,
};
use windows::Win32::System::IO::CancelIoEx;
use windows_core::PCWSTR;

pub type ScanCallback = Arc<dyn Fn(ScanResult, bool) + Send + Sync>;

/// Event-driven native Win32 `ReadDirectoryChangesW` real-time filesystem monitor
/// with bounded queue (capacity 1024) and per-file debounce.
pub struct RealTimeMonitor {
    engine: Arc<CompositeAntivirusEngine>,
    quarantine: Arc<QuarantineManager>,
    running: Arc<AtomicBool>,
    watched_handles: Arc<Mutex<Vec<usize>>>,
    threads: Mutex<Vec<JoinHandle<()>>>,
    watched_count: Mutex<usize>,
}

impl RealTimeMonitor {
    pub fn new(engine: Arc<CompositeAntivirusEngine>, quarantine: Arc<QuarantineManager>) -> Self {
        Self {
            engine,
            quarantine,
            running: Arc::new(AtomicBool::new(false)),
            watched_handles: Arc::new(Mutex::new(Vec::new())),
            threads: Mutex::new(Vec::new()),
            watched_count: Mutex::new(0),
        }
    }

    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::Relaxed)
    }

    pub fn watched_directory_count(&self) -> usize {
        *self.watched_count.lock()
    }

    pub fn start(&self, config: MinimalAdConfig, on_event: Option<ScanCallback>) {
        self.stop();
        if !config.real_time_protection_enabled {
            return;
        }
        let mut dirs: Vec<PathBuf> = config
            .monitored_directories
            .iter()
            .map(PathBuf::from)
            .filter(|p| p.is_dir())
            .collect();
        dirs.sort();
        dirs.dedup();
        if dirs.is_empty() {
            return;
        }

        self.running.store(true, Ordering::SeqCst);
        *self.watched_count.lock() = dirs.len();

        let (tx, rx): (Sender<PathBuf>, Receiver<PathBuf>) = bounded(1024);
        let debounce_map: Arc<Mutex<HashMap<PathBuf, Instant>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let mut handles_vec = self.threads.lock();

        for dir in dirs {
            let tx_clone = tx.clone();
            let running = Arc::clone(&self.running);
            let watched_handles = Arc::clone(&self.watched_handles);
            let debounce = Arc::clone(&debounce_map);
            let handle = thread::Builder::new()
                .name("mad-rt-watch".to_string())
                .spawn(move || {
                    watch_directory_loop(dir, tx_clone, running, watched_handles, debounce);
                });
            if let Ok(h) = handle {
                handles_vec.push(h);
            }
        }
        drop(tx);

        let engine = Arc::clone(&self.engine);
        let quarantine = Arc::clone(&self.quarantine);
        let running = Arc::clone(&self.running);
        let debounce_ms = config.real_time_debounce_ms.clamp(50, 5000) as u64;
        if let Ok(consumer) = thread::Builder::new()
            .name("mad-rt-scan".to_string())
            .spawn(move || {
                while running.load(Ordering::Relaxed) {
                    let Ok(path) = rx.recv_timeout(Duration::from_millis(200)) else {
                        continue;
                    };
                    let ts = debounce_map.lock().get(&path).copied();
                    if let Some(first_ts) = ts {
                        let elapsed = first_ts.elapsed();
                        let target = Duration::from_millis(debounce_ms);
                        if elapsed < target {
                            thread::sleep(target - elapsed);
                        }
                        if debounce_map.lock().get(&path).copied() != Some(first_ts) {
                            continue;
                        }
                        debounce_map.lock().remove(&path);
                    }
                    if !path.is_file() {
                        continue;
                    }
                    let res = engine.scan_file(&path, &config, true, false);
                    let mut quarantined = false;
                    if res.verdict == ScanVerdict::MalwareDetected && config.auto_quarantine_threats
                    {
                        let threat = res.threat_name.as_deref().unwrap_or("Malware.Detected");
                        if quarantine.quarantine_file(&path, threat).is_ok() {
                            engine.cache().invalidate(&path.to_string_lossy());
                            quarantined = true;
                        }
                    }
                    if let Some(cb) = &on_event {
                        cb(res, quarantined);
                    }
                }
            })
        {
            handles_vec.push(consumer);
        }
    }

    pub fn stop(&self) {
        self.running.store(false, Ordering::SeqCst);
        *self.watched_count.lock() = 0;
        {
            let handles = self.watched_handles.lock();
            for &raw in handles.iter() {
                let h = HANDLE(raw as *mut std::ffi::c_void);
                // SAFETY: Cancels blocking ReadDirectoryChangesW I/O so watcher threads exit cleanly.
                unsafe {
                    let _ = CancelIoEx(h, None);
                }
            }
        }
        let threads: Vec<_> = self.threads.lock().drain(..).collect();
        for t in threads {
            let _ = t.join();
        }
        self.watched_handles.lock().clear();
    }
}

impl Drop for RealTimeMonitor {
    fn drop(&mut self) {
        self.stop();
    }
}

fn watch_directory_loop(
    dir: PathBuf,
    tx: Sender<PathBuf>,
    running: Arc<AtomicBool>,
    watched_handles: Arc<Mutex<Vec<usize>>>,
    debounce: Arc<Mutex<HashMap<PathBuf, Instant>>>,
) {
    let wide = to_wide(&dir.to_string_lossy());
    // SAFETY: Standard Win32 directory handle open for ReadDirectoryChangesW.
    let handle = unsafe {
        CreateFileW(
            PCWSTR(wide.as_ptr()),
            FILE_LIST_DIRECTORY.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            None,
        )
    };
    let Ok(handle) = handle else {
        return;
    };
    if handle == INVALID_HANDLE_VALUE {
        return;
    }

    watched_handles.lock().push(handle.0 as usize);
    let mut buffer = vec![0u8; 32 * 1024];

    while running.load(Ordering::Relaxed) {
        let mut bytes_returned = 0u32;
        let ok = unsafe {
            ReadDirectoryChangesW(
                handle,
                buffer.as_mut_ptr() as *mut std::ffi::c_void,
                buffer.len() as u32,
                true,
                FILE_NOTIFY_CHANGE_FILE_NAME
                    | FILE_NOTIFY_CHANGE_LAST_WRITE
                    | FILE_NOTIFY_CHANGE_SIZE,
                Some(&mut bytes_returned),
                None,
                None,
            )
        };
        if ok.is_err() || bytes_returned == 0 {
            break;
        }

        let mut offset = 0usize;
        while offset + std::mem::size_of::<FILE_NOTIFY_INFORMATION>() <= bytes_returned as usize {
            // SAFETY: Buffer is properly aligned for DWORD-aligned FILE_NOTIFY_INFORMATION entries.
            let info = unsafe { &*(buffer.as_ptr().add(offset) as *const FILE_NOTIFY_INFORMATION) };
            let name_len = (info.FileNameLength as usize) / 2;
            let name_ptr = info.FileName.as_ptr();
            let name_slice = unsafe { std::slice::from_raw_parts(name_ptr, name_len) };
            let rel = String::from_utf16_lossy(name_slice);
            if matches!(
                info.Action,
                FILE_ACTION_ADDED | FILE_ACTION_MODIFIED | FILE_ACTION_RENAMED_NEW_NAME
            ) {
                let full = Path::new(&dir).join(rel);
                debounce.lock().insert(full.clone(), Instant::now());
                let _ = tx.try_send(full);
            }
            if info.NextEntryOffset == 0 {
                break;
            }
            offset += info.NextEntryOffset as usize;
        }
    }

    watched_handles.lock().retain(|&h| h != handle.0 as usize);
    unsafe {
        let _ = CloseHandle(handle);
    }
}
