//! Real-time protection: Windows reports changed files, and each one is scanned once it has been quiet for a moment.
//!
//! Two threads that sleep until something happens: one waits for changes in all folders, the other scans.

use std::collections::HashMap;
use std::ffi::{OsString, c_void};
use std::fs::OpenOptions;
use std::os::windows::ffi::OsStringExt;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::IntoRawHandle;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use minimalad_core::config::ConfigStore;
use minimalad_core::text::add_unique;
use minimalad_win32::OwnedHandle;
use parking_lot::{Condvar, Mutex};
use windows::Win32::Foundation::{HANDLE, WAIT_OBJECT_0};
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows::Win32::System::Threading::{CreateEventW, INFINITE, SetEvent, WaitForMultipleObjects};

use crate::access::{is_local_drive_path, is_privileged};
use crate::quarantine::{Quarantine, QuarantineItem};
use crate::scanner::{ScanOptions, Scanned, Scanner};

const QUEUE_LIMIT: usize = 1024;
/// As large as the C# version uses. More than 64 KB does not work on network drives.
const BUFFER_WORDS: usize = 32 * 1024 / 4;
/// `WaitForMultipleObjects` takes 64 handles, and one is the stop event.
const MAX_FOLDERS: usize = 63;
const RETRY_LOCKED: Duration = Duration::from_secs(2);
const MAX_TRIES: u8 = 3;
const STACK: usize = 256 * 1024;

pub struct MonitorEvent {
    pub scanned: Scanned,
    pub quarantined: Option<QuarantineItem>,
}

type OnEvent = dyn Fn(MonitorEvent) + Send + Sync;

struct Waiting {
    due: Instant,
    tries: u8,
}

struct Shared {
    queue: Mutex<HashMap<PathBuf, Waiting>>,
    changed: Condvar,
    stopping: AtomicBool,
    lost: AtomicU64,
}

impl Shared {
    fn add(&self, path: PathBuf, delay: Duration, tries: u8) {
        let mut queue = self.queue.lock();
        if queue.len() >= QUEUE_LIMIT && !queue.contains_key(&path) {
            let oldest = queue.iter().min_by_key(|(_, w)| w.due).map(|(path, _)| path.clone());
            if let Some(oldest) = oldest {
                queue.remove(&oldest);
                self.lost.fetch_add(1, Ordering::Relaxed);
            }
        }
        queue.insert(path, Waiting { due: Instant::now() + delay, tries });
        self.changed.notify_one();
    }

    /// Waits for the next file that is due. `None` when the monitor stops.
    fn next(&self) -> Option<(PathBuf, u8)> {
        let mut queue = self.queue.lock();
        loop {
            if self.stopping.load(Ordering::Relaxed) {
                return None;
            }
            let first = queue.iter().min_by_key(|(_, w)| w.due).map(|(path, w)| (path.clone(), w.due));
            match first {
                None => {
                    // Give back what a large copy needed.
                    queue.shrink_to(16);
                    self.changed.wait(&mut queue);
                }
                Some((path, due)) if due <= Instant::now() => {
                    let tries = queue.remove(&path).map_or(0, |w| w.tries);
                    return Some((path, tries));
                }
                Some((_, due)) => {
                    self.changed.wait_until(&mut queue, due);
                }
            }
        }
    }
}

struct Running {
    stop: Arc<OwnedHandle>,
    shared: Arc<Shared>,
    threads: Vec<JoinHandle<()>>,
    folders: Vec<String>,
}

pub struct Monitor {
    config: Arc<ConfigStore>,
    scanner: Arc<Scanner>,
    quarantine: Arc<Quarantine>,
    on_event: Arc<OnEvent>,
    running: Mutex<Option<Running>>,
}

impl Monitor {
    pub fn new(
        config: Arc<ConfigStore>,
        scanner: Arc<Scanner>,
        quarantine: Arc<Quarantine>,
        on_event: Arc<OnEvent>,
    ) -> Self {
        Self { config, scanner, quarantine, on_event, running: Mutex::new(None) }
    }

    pub fn is_running(&self) -> bool {
        self.running.lock().is_some()
    }

    pub fn folders(&self) -> Vec<String> {
        self.running.lock().as_ref().map(|r| r.folders.clone()).unwrap_or_default()
    }

    /// Changes that were missed because too many came at once.
    pub fn lost_events(&self) -> u64 {
        self.running.lock().as_ref().map_or(0, |r| r.shared.lost.load(Ordering::Relaxed))
    }

    /// Starts with the current settings, or restarts. Does nothing when real-time protection is switched off.
    pub fn start(&self) {
        let mut running = self.running.lock();
        stop(running.take());
        let config = self.config.load();
        if !config.real_time_protection_enabled {
            return;
        }
        let mut wanted = Vec::new();
        for folder in &config.monitored_directories {
            // A service that opens a share would log on there with the account of the PC.
            if Path::new(folder).is_dir() && (is_local_drive_path(Path::new(folder)) || !is_privileged()) {
                add_unique(&mut wanted, folder);
            }
        }
        // Folders that may not be read are left out, without failing the others.
        let watches: Vec<Watch> =
            wanted.iter().take(MAX_FOLDERS).filter_map(|f| Watch::open(Path::new(f)).ok()).collect();
        let folders = watches.iter().map(|w| w.folder.to_string_lossy().into_owned()).collect();
        let Ok(stop) = new_event() else { return };
        let stop = Arc::new(stop);
        let shared = Arc::new(Shared {
            queue: Mutex::default(),
            changed: Condvar::new(),
            stopping: AtomicBool::new(false),
            lost: AtomicU64::new(0),
        });

        let watcher = {
            let (stop, shared, config) = (stop.clone(), shared.clone(), self.config.clone());
            move || watch(watches, &stop, &shared, &config)
        };
        let worker = {
            let (shared, scanner, on_event) = (shared.clone(), self.scanner.clone(), self.on_event.clone());
            let (config, quarantine) = (self.config.clone(), self.quarantine.clone());
            move || scan_queue(&shared, &config, &scanner, &quarantine, &*on_event)
        };
        let started = Running { stop, shared, threads: Vec::new(), folders };
        let started = [("watch", Box::new(watcher) as Box<dyn FnOnce() + Send>), ("scan", Box::new(worker))]
            .into_iter()
            .try_fold(started, |mut started, (name, work)| {
                match std::thread::Builder::new().name(name.into()).stack_size(STACK).spawn(work) {
                    Ok(thread) => {
                        started.threads.push(thread);
                        Ok(started)
                    }
                    Err(_) => Err(started),
                }
            });
        match started {
            Ok(started) => *running = Some(started),
            Err(partly) => self::stop(Some(partly)),
        }
    }

    pub fn stop(&self) {
        stop(self.running.lock().take());
    }
}

impl Drop for Monitor {
    fn drop(&mut self) {
        self.stop();
    }
}

fn stop(running: Option<Running>) {
    let Some(running) = running else { return };
    {
        // With the lock held the scan thread is either waiting or will see the flag before it waits.
        let _queue = running.shared.queue.lock();
        running.shared.stopping.store(true, Ordering::Relaxed);
        running.shared.changed.notify_all();
    }
    // SAFETY: the event is owned by `running`.
    let _ = unsafe { SetEvent(running.stop.raw()) };
    for thread in running.threads {
        let _ = thread.join();
    }
}

fn new_event() -> windows::core::Result<OwnedHandle> {
    // SAFETY: an unnamed manual-reset event, owned right away.
    unsafe {
        let event = CreateEventW(None, true, false, None)?;
        OwnedHandle::new(event).ok_or_else(windows::core::Error::from_thread)
    }
}

/// One watched folder. Windows writes to `overlapped` and `buffer` while a request is pending, so both live on the
/// heap and are only freed after the request ended.
struct Watch {
    folder: PathBuf,
    handle: OwnedHandle,
    event: OwnedHandle,
    overlapped: Box<OVERLAPPED>,
    buffer: Box<[u32]>,
    pending: bool,
}

// SAFETY: the pointers inside OVERLAPPED are only the event handle, and a watch is used by one thread at a time.
unsafe impl Send for Watch {}

impl Watch {
    fn open(folder: &Path) -> std::io::Result<Self> {
        let folder = std::path::absolute(folder)?;
        let file = OpenOptions::new()
            .access_mode(FILE_LIST_DIRECTORY.0)
            .share_mode(FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0 | FILE_SHARE_DELETE.0)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0 | FILE_FLAG_OVERLAPPED.0)
            .open(&folder)?;
        // SAFETY: `into_raw_handle` gives up ownership of a valid handle.
        let handle =
            unsafe { OwnedHandle::new(HANDLE(file.into_raw_handle())) }.ok_or_else(std::io::Error::last_os_error)?;
        let event = new_event().map_err(std::io::Error::other)?;
        let overlapped = Box::new(OVERLAPPED { hEvent: event.raw(), ..Default::default() });
        let buffer = vec![0u32; BUFFER_WORDS].into_boxed_slice();
        let mut watch = Self { folder, handle, event, overlapped, buffer, pending: false };
        watch.request();
        if watch.pending { Ok(watch) } else { Err(std::io::Error::last_os_error()) }
    }

    fn request(&mut self) {
        let filter = FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_LAST_WRITE | FILE_NOTIFY_CHANGE_SIZE;
        // SAFETY: buffer and overlapped stay in place until the request ended, see `Drop`.
        self.pending = unsafe {
            ReadDirectoryChangesW(
                self.handle.raw(),
                self.buffer.as_mut_ptr().cast::<c_void>(),
                size_of_val(&*self.buffer) as u32,
                true,
                filter,
                None,
                Some(&mut *self.overlapped),
                None,
            )
        }
        .is_ok();
    }

    /// Number of bytes in the buffer after the event was set. 0 means that changes were lost.
    fn finished(&mut self) -> Option<usize> {
        let mut bytes = 0;
        // SAFETY: the request belongs to this handle and overlapped structure.
        let result = unsafe { GetOverlappedResult(self.handle.raw(), &*self.overlapped, &mut bytes, false) };
        self.pending = false;
        result.ok().map(|()| bytes as usize)
    }

    fn changed_files(&self, bytes: usize, mut found: impl FnMut(PathBuf)) {
        // The last name is not padded, so a length may end in the middle of a word.
        let words = &self.buffer[..bytes.div_ceil(4).min(self.buffer.len())];
        let mut at = 0;
        // Entry: offset of the next one, action, length of the name in bytes, name.
        while let Some([next, action, length]) = words.get(at..at + 3) {
            let units = *length as usize / 2;
            let Some(name) = words.get(at + 3..at + 3 + units.div_ceil(2)) else { return };
            let name: Vec<u16> = name.iter().flat_map(|w| [*w as u16, (*w >> 16) as u16]).take(units).collect();
            if [FILE_ACTION_ADDED.0, FILE_ACTION_MODIFIED.0, FILE_ACTION_RENAMED_NEW_NAME.0].contains(action) {
                found(self.folder.join(OsString::from_wide(&name)));
            }
            if *next == 0 {
                return;
            }
            at += *next as usize / 4;
        }
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        if self.pending {
            let mut bytes = 0;
            // SAFETY: cancels the own request and waits until Windows no longer uses the buffer.
            unsafe {
                let _ = CancelIoEx(self.handle.raw(), Some(&*self.overlapped));
                let _ = GetOverlappedResult(self.handle.raw(), &*self.overlapped, &mut bytes, true);
            }
        }
    }
}

fn watch(mut watches: Vec<Watch>, stop: &OwnedHandle, shared: &Shared, config: &ConfigStore) {
    loop {
        let handles: Vec<HANDLE> = std::iter::once(stop.raw()).chain(watches.iter().map(|w| w.event.raw())).collect();
        // SAFETY: all handles are owned by `stop` and `watches`, which outlive the call.
        let signaled = unsafe { WaitForMultipleObjects(&handles, false, INFINITE) };
        let index = signaled.0.wrapping_sub(WAIT_OBJECT_0.0) as usize;
        if index == 0 || index > watches.len() {
            return;
        }
        let watch = &mut watches[index - 1];
        let Some(bytes) = watch.finished() else {
            // The folder was deleted or its drive removed.
            watches.remove(index - 1);
            continue;
        };
        if bytes == 0 {
            shared.lost.fetch_add(1, Ordering::Relaxed);
        } else {
            let quiet = Duration::from_millis(config.load().real_time_debounce_ms.clamp(50, 5000) as u64);
            watch.changed_files(bytes, |path| shared.add(path, quiet, 0));
        }
        // Starting a request also resets its event.
        watch.request();
        if !watch.pending {
            watches.remove(index - 1);
        }
    }
}

fn scan_queue(shared: &Shared, config: &ConfigStore, scanner: &Scanner, quarantine: &Quarantine, on_event: &OnEvent) {
    while let Some((path, tries)) = shared.next() {
        let settings = config.load();
        if !settings.real_time_protection_enabled || !path.is_file() {
            continue;
        }
        let options = ScanOptions { real_time: true, ..ScanOptions::manual(&shared.stopping) };
        let scanned = scanner.scan_file(&path, &options);
        if shared.stopping.load(Ordering::Relaxed) {
            return;
        }
        if scanned.was_locked && tries + 1 < MAX_TRIES {
            shared.add(path, RETRY_LOCKED, tries + 1);
            continue;
        }
        let mut quarantined = None;
        if scanned.result.is_threat() && settings.auto_quarantine_threats {
            let threat = scanned.result.threat_name.as_deref().unwrap_or("Unknown");
            // The file may be gone or locked by now. The event still tells about it.
            quarantined = quarantine.add(&path, threat, scanned.identity, None).ok();
            if quarantined.is_some() {
                scanner.cache().invalidate(&scanned.result.file_path);
            }
        }
        on_event(MonitorEvent { scanned, quarantined });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cache::ScanCache;
    use crate::runtime::test_support::{TempFolder, copy_signatures, hash_line, plain_config};
    use std::sync::mpsc;

    #[test]
    fn a_dropped_threat_is_quarantined() {
        let folder = TempFolder::new("monitor");
        let watched = folder.path().join("WatchedDownloads");
        std::fs::create_dir_all(watched.join("sub")).unwrap();
        let signatures = copy_signatures(&folder);
        let threat = b"MINIMALAD-REALTIME-TEST-SYNTHETIC-THREAT-2026";
        std::fs::write(signatures.join("rt-test.hsb"), hash_line(threat, "Test.RealTime.Synthetic")).unwrap();
        let config = Arc::new(ConfigStore::new(folder.path().join("config.json")));
        let mut settings = plain_config();
        settings.monitored_directories = vec![watched.to_string_lossy().into(), r"C:\does\not\exist".into()];
        settings.real_time_debounce_ms = 100;
        config.save(&settings).unwrap();
        let data = folder.path().join("data");
        let scanner = Arc::new(Scanner::new(config.clone(), ScanCache::new(None, 1000), signatures, data));
        let quarantine = Arc::new(Quarantine::new(folder.path().join("vault")));
        let (send, events) = mpsc::channel();
        let send = Mutex::new(send);
        let on_event = Arc::new(move |event: MonitorEvent| {
            let _ = send.lock().send(event);
        });
        let monitor = Monitor::new(config, scanner, quarantine.clone(), on_event);
        monitor.start();
        assert!(monitor.is_running());
        assert_eq!(monitor.folders().len(), 1);

        let next = |name: &str| loop {
            let event =
                events.recv_timeout(Duration::from_secs(10)).unwrap_or_else(|e| panic!("no event for {name}: {e}"));
            if event.scanned.path.file_name().unwrap() == name {
                break event;
            }
        };
        let dropped = watched.join("dropper.exe");
        std::fs::write(&dropped, threat).unwrap();
        let event = next("dropper.exe");
        assert_eq!(event.scanned.result.threat_name.as_deref(), Some("Test.RealTime.Synthetic"));
        assert!(event.quarantined.is_some() && !dropped.exists());

        // In a subfolder, under a new name, and with a name outside ASCII.
        std::fs::write(folder.path().join("outside.tmp"), threat).unwrap();
        std::fs::rename(folder.path().join("outside.tmp"), watched.join("sub").join("été 文.exe")).unwrap();
        assert!(next("été 文.exe").quarantined.is_some());

        // Restarting works, and after stopping nothing is reported.
        monitor.start();
        std::fs::write(watched.join("clean.exe"), b"clean").unwrap();
        assert!(!next("clean.exe").scanned.result.is_threat());
        monitor.stop();
        assert!(!monitor.is_running());
        std::fs::write(&dropped, threat).unwrap();
        assert!(events.recv_timeout(Duration::from_millis(500)).is_err());
        assert!(dropped.exists());
        assert_eq!(quarantine.count(), 2);
    }

    #[test]
    fn the_queue_is_bounded_and_waits_for_quiet() {
        let shared = Shared {
            queue: Mutex::default(),
            changed: Condvar::new(),
            stopping: AtomicBool::new(false),
            lost: AtomicU64::new(0),
        };
        for i in 0..QUEUE_LIMIT + 5 {
            shared.add(PathBuf::from(i.to_string()), Duration::ZERO, 0);
        }
        assert_eq!(shared.queue.lock().len(), QUEUE_LIMIT);
        assert_eq!(shared.lost.load(Ordering::Relaxed), 5);
        assert_eq!(shared.next().unwrap().0, Path::new("5"));
        // A new change of the same file starts the quiet time again.
        shared.queue.lock().clear();
        shared.add("a".into(), Duration::ZERO, 0);
        let started = Instant::now();
        shared.add("a".into(), Duration::from_millis(80), 0);
        assert_eq!(shared.next().unwrap().0, Path::new("a"));
        assert!(started.elapsed() >= Duration::from_millis(80));
        shared.stopping.store(true, Ordering::Relaxed);
        assert!(shared.next().is_none());
    }
}
