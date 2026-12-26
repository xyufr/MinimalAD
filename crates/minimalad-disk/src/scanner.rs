//! Measures a folder or drive with several threads. It only reads. Links are listed but not followed, and a file with
//! several hard links counts once.

use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasherDefault, Hasher};
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use parking_lot::{Condvar, Mutex, MutexGuard};
use windows::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, WIN32_ERROR};
use windows::core::Error;

use crate::directory::{Folder, Listing, Reader, normalize, resolve};
use crate::store::EncodedName;
use crate::tree::{Arena, DiskMarks, DiskScanIssue, DiskScanTree, Node, NodeId, ROOT, ending, extension_from};
use crate::volume::{drive_kind, worker_count};

const MAX_ISSUES: usize = 500;
const PROGRESS_INTERVAL: Duration = Duration::from_millis(150);

/// Stops or pauses a scan from another thread.
#[derive(Debug, Default)]
pub struct ScanControl {
    cancelled: AtomicBool,
    /// The same as in `pause`, to look at without a lock.
    paused: AtomicBool,
    pause: Mutex<Pause>,
    changed: Condvar,
}

#[derive(Debug, Default)]
struct Pause {
    since: Option<Instant>,
    earlier: Duration,
}

impl ScanControl {
    pub fn new() -> Arc<Self> {
        Arc::default()
    }

    /// Ends the scan soon, also when it is paused. It then returns what it has found so far.
    pub fn cancel(&self) {
        // Under the lock, so that no thread is between its check and its wait.
        let _pause = self.pause.lock();
        self.cancelled.store(true, Ordering::Relaxed);
        self.changed.notify_all();
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }

    pub fn pause(&self) {
        let mut pause = self.pause.lock();
        pause.since.get_or_insert_with(Instant::now);
        self.paused.store(true, Ordering::Relaxed);
    }

    pub fn resume(&self) {
        let mut pause = self.pause.lock();
        if let Some(since) = pause.since.take() {
            pause.earlier += since.elapsed();
        }
        self.paused.store(false, Ordering::Relaxed);
        self.changed.notify_all();
    }

    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::Relaxed)
    }

    fn wait_while_paused(&self) {
        let mut pause = self.pause.lock();
        while pause.since.is_some() && !self.is_cancelled() {
            self.changed.wait(&mut pause);
        }
    }

    fn paused_time(&self) -> Duration {
        let pause = self.pause.lock();
        pause.earlier + pause.since.map_or(Duration::ZERO, |s| s.elapsed())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScanProgress {
    /// The folder that was just read.
    pub path: PathBuf,
    pub files: u32,
    pub folders: u32,
    pub allocated: u64,
}

#[derive(Debug)]
pub enum ScanError {
    /// Not something that can be a path.
    InvalidPath(std::io::Error),
    /// More than a result can hold, which is 33 million folders or several billion files.
    TooLarge,
}

impl std::fmt::Display for ScanError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ScanError::InvalidPath(e) => write!(f, "{e}"),
            ScanError::TooLarge => f.write_str("Too many files."),
        }
    }
}

impl std::error::Error for ScanError {}

/// File numbers are already well spread; one multiplication is enough to use them as a hash.
#[derive(Default)]
struct IdHasher(u64);

impl Hasher for IdHasher {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        for byte in bytes {
            self.write_u64(u64::from(*byte) ^ self.0);
        }
    }

    fn write_u64(&mut self, value: u64) {
        let mixed = value.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        self.0 = mixed ^ mixed >> 32;
    }
}

/// A folder that is waiting to be read. The root has no parent that is open.
struct Pending {
    index: NodeId,
    parent: Option<Arc<Folder>>,
}

struct State {
    arena: Arena,
    seen_files: HashSet<u64, BuildHasherDefault<IdHasher>>,
    known_extensions: HashMap<Box<str>, u16>,
    pending: Vec<Pending>,
    issues: Vec<DiskScanIssue>,
    issue_count: usize,
    /// Threads that are reading a folder, which can bring more work.
    working: usize,
    waiting: usize,
    too_large: bool,
    files: u32,
    folders: u32,
    allocated: u64,
    last_progress: Instant,
}

type Progress<'a> = &'a (dyn Fn(ScanProgress) + Sync);

struct Run<'a> {
    root: PathBuf,
    control: &'a ScanControl,
    progress: Option<Progress<'a>>,
    state: Mutex<State>,
    more: Condvar,
}

/// Scans until done or cancelled. A cancelled scan returns what it has found so far.
///
/// `progress` is called from other threads, a few times a second. The calling thread takes part in the work.
pub fn scan(path: &Path, control: &ScanControl, progress: Option<Progress>) -> Result<DiskScanTree, ScanError> {
    let normalized = normalize(path).map_err(ScanError::InvalidPath)?;
    let workers = worker_count(drive_kind(&resolve(&normalized)));
    scan_with(path, control, progress, workers)
}

/// Like [`scan`] with a given number of threads.
pub fn scan_with(
    path: &Path,
    control: &ScanControl,
    progress: Option<Progress>,
    workers: usize,
) -> Result<DiskScanTree, ScanError> {
    let started = Instant::now();
    let paused_before = control.paused_time();
    // The deletion rules compare paths, so there must be only one way to write each.
    let root = normalize(path).and_then(|p| normalize(&resolve(&p))).map_err(ScanError::InvalidPath)?;
    let arena = Arena::new(root.file_name().unwrap_or(root.as_os_str())).ok_or(ScanError::TooLarge)?;
    let run = Run {
        root,
        control,
        progress,
        state: Mutex::new(State {
            arena,
            seen_files: HashSet::default(),
            known_extensions: HashMap::from([(Box::default(), 0)]),
            pending: vec![Pending { index: ROOT, parent: None }],
            issues: Vec::new(),
            issue_count: 0,
            working: 0,
            waiting: 0,
            too_large: false,
            files: 0,
            folders: 1,
            allocated: 0,
            last_progress: started,
        }),
        more: Condvar::new(),
    };
    std::thread::scope(|scope| {
        for _ in 1..workers {
            // With fewer threads than wanted, the others do the work.
            let _ = std::thread::Builder::new()
                .name("disk-usage-scan".into())
                .stack_size(256 * 1024)
                .spawn_scoped(scope, || run.work());
        }
        run.work();
    });

    let Run { root, state, .. } = run;
    let state = state.into_inner();
    if state.too_large {
        return Err(ScanError::TooLarge);
    }
    drop(state.seen_files);
    let mut tree = DiskScanTree::new(root, state.arena, state.issues, state.issue_count, control.is_cancelled());
    tree.set_duration(started.elapsed().saturating_sub(control.paused_time().saturating_sub(paused_before)));
    Ok(tree)
}

impl Run<'_> {
    fn work(&self) {
        let mut reader = Reader::new();
        let mut listing = Listing::default();
        let mut name = Vec::new();
        let mut extensions = Vec::new();
        // Spares the lock and the conversion for extensions that this thread has seen before.
        let mut known = HashMap::new();
        let mut next = self.take(self.state.lock(), &mut name);
        while let Some(Pending { index, parent }) = next {
            listing.clear();
            let folder = self.open(index, parent.as_deref(), &mut name);
            // Closes the parent folder when this was its last subfolder.
            drop(parent);
            let error = match &folder {
                Ok(folder) => reader.read(folder, &mut listing, || self.control.is_cancelled()).err(),
                Err(error) => Some(*error),
            };
            self.find_extensions(&listing, &mut known, &mut extensions);

            let measures = listing.items.iter().any(|item| item.is_estimate);
            if measures {
                self.state.lock().claim(&mut listing);
                if let Ok(folder) = &folder {
                    listing.measure(folder);
                }
            }

            let mut state = self.state.lock();
            if !measures {
                state.claim(&mut listing);
            }
            if let Some(error) = error {
                self.add_issue(&mut state, index, error);
            }
            if state.add(index, folder.as_ref().ok(), &listing, &extensions).is_none() {
                state.too_large = true;
            }
            state.working -= 1;
            for _ in 0..state.waiting.min(state.pending.len()) {
                self.more.notify_one();
            }
            if let Some(progress) = self.progress
                && state.last_progress.elapsed() >= PROGRESS_INTERVAL
            {
                state.last_progress = Instant::now();
                let report = ScanProgress {
                    path: state.arena.path(&self.root, index),
                    files: state.files,
                    folders: state.folders,
                    allocated: state.allocated,
                };
                // Still counted as working, so that the others do not take a short pause for the end.
                state.working += 1;
                drop(state);
                progress(report);
                state = self.state.lock();
                state.working -= 1;
            }
            next = self.take(state, &mut name);
            // Only now, because closing a folder takes a while and the other threads need the lock.
            drop(folder);
        }
    }

    /// The next folder and its name, or `None` at the end.
    fn take(&self, mut state: MutexGuard<State>, name: &mut Vec<u16>) -> Option<Pending> {
        loop {
            if self.control.is_paused() {
                MutexGuard::unlocked(&mut state, || self.control.wait_while_paused());
            }
            if self.control.is_cancelled() || state.too_large {
                state.pending.clear();
            }
            if let Some(next) = state.pending.pop() {
                state.working += 1;
                name.clear();
                name.extend(state.arena.name(next.index).encode_wide());
                return Some(next);
            }
            if state.working == 0 {
                // Lets the other threads stop too.
                self.more.notify_all();
                return None;
            }
            // A folder that another thread is reading can still bring more work.
            state.waiting += 1;
            self.more.wait(&mut state);
            state.waiting -= 1;
        }
    }

    fn open(&self, index: NodeId, parent: Option<&Folder>, name: &mut [u16]) -> Result<Arc<Folder>, WIN32_ERROR> {
        let Some(parent) = parent else { return Folder::open(&self.root, true).map(Arc::new) };
        match parent.open_folder(name) {
            Err(error) if !matches!(error, ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND | ERROR_ACCESS_DENIED) => {
                // Some network file systems may not know how to open by name alone.
                let path = self.state.lock().arena.path(&self.root, index);
                Folder::open(&path, false)
            }
            result => result,
        }
        .map(Arc::new)
    }

    fn find_extensions(&self, listing: &Listing, known: &mut HashMap<Vec<u8>, u16>, extensions: &mut Vec<u16>) {
        extensions.clear();
        extensions.extend(listing.items.iter().map(|item| {
            let Some(ending) = (!item.is_folder).then(|| ending(listing.name(item))).flatten() else { return 0 };
            if let Some(place) = known.get(ending.as_encoded_bytes()) {
                return *place;
            }
            let extension = extension_from(listing.name(item));
            let mut state = self.state.lock();
            let State { arena, known_extensions, .. } = &mut *state;
            let place = arena.add_extension(&extension, known_extensions);
            known.insert(ending.as_encoded_bytes().to_vec(), place);
            place
        }));
    }

    fn add_issue(&self, state: &mut State, index: NodeId, error: WIN32_ERROR) {
        // Folders that disappear during the scan are normal.
        if index != ROOT && matches!(error, ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND) {
            return;
        }
        state.issue_count += 1;
        if state.issues.len() < MAX_ISSUES {
            let path = state.arena.path(&self.root, index);
            state.issues.push(DiskScanIssue { path, reason: Error::from(error).message() });
        }
    }
}

impl State {
    /// Finds the files that were found before under another name.
    fn claim(&mut self, listing: &mut Listing) {
        for item in listing.items.iter_mut().filter(|item| !item.is_folder) {
            let has_id = item.file_id != 0 && item.file_id != u64::MAX;
            item.is_counted = !has_id || self.seen_files.insert(item.file_id);
        }
    }

    /// Adds the content of a folder. `None` when there is no more room.
    fn add(&mut self, index: NodeId, folder: Option<&Arc<Folder>>, listing: &Listing, ext: &[u16]) -> Option<()> {
        if !self.arena.has_room(listing.items.len()) {
            return None;
        }
        let first = self.arena.nodes.len() as u32;
        for (item, extension) in listing.items.iter().zip(ext) {
            let name = EncodedName::new(listing.name(item));
            if item.is_folder {
                let child = self.arena.nodes.len() as u32;
                self.arena.add_folder(name, index, item.modified, item.is_link, item.marks)?;
                self.folders += 1;
                if !item.is_link {
                    self.pending.push(Pending { index: child, parent: folder.cloned() });
                }
                continue;
            }
            let counted = item.is_counted;
            let (size, allocated) = if counted { (item.size, item.allocated) } else { (0, 0) };
            let name = self.arena.names.add(name)?;
            let mut marks = item.marks;
            marks.set(DiskMarks::HARD_LINK, !counted);
            let node = Node::file(name, index, size, allocated, item.modified, *extension, item.is_link);
            self.arena.nodes.push(node.marked(marks));
            self.files += 1;
            self.allocated += allocated;
        }
        self.arena.set_children(index, first..self.arena.nodes.len() as u32);
        Some(())
    }
}
