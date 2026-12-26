//! The scan, which goes on while other pages are shown or the window is closed.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use minimalad_antivirus::models::{DirectoryScanSummary, ScanResult, ScanVerdict};
use minimalad_core::i18n::t;
use minimalad_core::tf;
use minimalad_ipc::ClientError;
use minimalad_toolkit::UiHandle;
use minimalad_win32::shell::known_folder;
use windows::Win32::UI::Shell::FOLDERID_Downloads;

use crate::Host;

/// Numbers of a scan that runs in this process. The service only reports the end.
#[derive(Clone, Debug, Default)]
pub(crate) struct Progress {
    pub files: usize,
    pub threats: usize,
    pub current: String,
}

pub(crate) struct Running {
    pub path: PathBuf,
    pub is_file: bool,
    since: Instant,
    progress: Arc<Mutex<Progress>>,
    cancel: Arc<AtomicBool>,
}

impl Running {
    pub fn elapsed(&self) -> Duration {
        self.since.elapsed()
    }
    pub fn progress(&self) -> MutexGuard<'_, Progress> {
        self.progress.lock().unwrap_or_else(|e| e.into_inner())
    }
    pub fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }
}

pub(crate) enum Outcome {
    File(ScanResult),
    Folder { summary: DirectoryScanSummary, cancelled: bool },
    Failed(ClientError),
}

impl Outcome {
    /// The threats, or a sample of the clean files when there are none.
    pub fn rows(&self) -> &[ScanResult] {
        match self {
            Outcome::File(result) => std::slice::from_ref(result),
            Outcome::Folder { summary, .. } if !summary.threats.is_empty() => &summary.threats,
            Outcome::Folder { summary, .. } => &summary.sample_results,
            Outcome::Failed(_) => &[],
        }
    }

    pub fn threats(&self) -> usize {
        match self {
            Outcome::File(result) => usize::from(result.verdict == ScanVerdict::MalwareDetected),
            Outcome::Folder { summary, .. } => summary.threat_count.max(0) as usize,
            Outcome::Failed(_) => 0,
        }
    }

    pub fn text(&self) -> String {
        match self {
            Outcome::File(r) => {
                let threat = r.threat_name.as_deref().unwrap_or("");
                tf!("FileScanDoneFmt", verdict_text(r.verdict), threat, r.elapsed.as_secs_f64() * 1000.0)
            }
            Outcome::Folder { summary: s, cancelled: true } => {
                tf!("SecScanCancelledFmt", s.total_evaluated, s.threat_count)
            }
            Outcome::Folder { summary: s, .. } => tf!(
                "FolderScanDoneFmt",
                s.elapsed_milliseconds,
                s.total_evaluated,
                s.clean_count,
                s.threat_count,
                s.cache_hit_count,
                s.skipped_count
            ),
            Outcome::Failed(error) => error.to_string(),
        }
    }
}

pub(crate) fn verdict_text(verdict: ScanVerdict) -> &'static str {
    t(match verdict {
        ScanVerdict::Clean => "ShellVerdictClean",
        ScanVerdict::MalwareDetected => "ShellVerdictThreat",
        ScanVerdict::Skipped => "ShellVerdictSkipped",
        ScanVerdict::Error => "ShellVerdictError",
    })
}

thread_local!(static CURRENT: RefCell<Weak<Antivirus>> = const { RefCell::new(Weak::new()) });

/// Shared by the page, the overview and the tray icon. There is one per program.
pub struct Antivirus {
    pub(crate) host: Rc<dyn Host>,
    ui: UiHandle,
    pub(crate) running: RefCell<Option<Running>>,
    pub(crate) outcome: RefCell<Option<Outcome>>,
    /// The page should switch to its scan section.
    pub(crate) show_scan: Cell<bool>,
    /// Counts finished scans, so that the page knows when its quarantine list is old.
    pub(crate) finished: Cell<u32>,
}

impl Antivirus {
    /// Must be called on the UI thread.
    pub fn new(host: Rc<dyn Host>) -> Rc<Self> {
        let this = Rc::new(Self {
            host,
            ui: UiHandle::current(),
            running: RefCell::default(),
            outcome: RefCell::default(),
            show_scan: Cell::new(false),
            finished: Cell::new(0),
        });
        CURRENT.set(Rc::downgrade(&this));
        this
    }

    pub fn is_scanning(&self) -> bool {
        self.running.borrow().is_some()
    }

    /// Scans the Downloads folder of the user and shows the page.
    pub fn scan_downloads(&self) {
        match known_folder(&FOLDERID_Downloads).filter(|folder| folder.is_dir()) {
            Some(folder) => self.scan(&folder),
            None => self.host.set_status(t("DownloadsNotFound").into()),
        }
    }

    /// Scans a file or folder and shows the page. While a scan runs, only the page is shown.
    pub fn scan(&self, path: &Path) {
        self.show_scan.set(true);
        self.host.show_page();
        if self.is_scanning() {
            self.host.set_status(t("SecScanBusy").into());
            return;
        }
        let is_file = path.is_file();
        let progress = Arc::new(Mutex::new(Progress::default()));
        let cancel = Arc::new(AtomicBool::new(false));
        let (client, ui, path) = (self.host.client(), self.ui.clone(), path.to_owned());
        let status =
            tf!(if is_file { "ScanningFileFmt" } else { "ScanningFolderFmt" }, path.to_string_lossy().as_ref());
        let running = Running {
            path: path.clone(),
            is_file,
            since: Instant::now(),
            progress: progress.clone(),
            cancel: cancel.clone(),
        };
        let started = std::thread::Builder::new().name("scan".into()).spawn(move || {
            let _running = minimalad_toolkit::executor::Running::new();
            let outcome = if is_file {
                client.scan_file(&path, &cancel).map(Outcome::File)
            } else {
                let mut on_result = |result: &ScanResult| {
                    let mut p = progress.lock().unwrap_or_else(|e| e.into_inner());
                    p.files += 1;
                    p.threats += usize::from(result.verdict == ScanVerdict::MalwareDetected);
                    p.current.clone_from(&result.file_path);
                };
                client
                    .scan_directory(&path, &cancel, &mut on_result)
                    .map(|summary| Outcome::Folder { summary, cancelled: cancel.load(Ordering::Relaxed) })
            };
            let outcome = outcome.unwrap_or_else(Outcome::Failed);
            ui.post(move || {
                if let Some(this) = CURRENT.with_borrow(Weak::upgrade) {
                    this.done(outcome);
                }
            });
        });
        match started {
            Ok(_) => {
                self.outcome.take();
                self.running.replace(Some(running));
                self.host.set_status(status);
            }
            Err(error) => self.host.set_status(error.to_string()),
        }
    }

    /// Ends the scan. What it found so far is kept when this process does the scan.
    pub fn cancel(&self) {
        if let Some(running) = &*self.running.borrow() {
            running.cancel.store(true, Ordering::Relaxed);
        }
    }

    fn done(&self, outcome: Outcome) {
        let text = outcome.text();
        self.running.take();
        self.outcome.replace(Some(outcome));
        self.finished.set(self.finished.get().wrapping_add(1));
        self.host.set_status(text);
        self.host.telemetry_changed();
    }
}
