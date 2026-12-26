//! What the disk page does on other threads.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};

use minimalad_core::i18n::t;
use minimalad_disk::*;
use minimalad_toolkit::Waker;
use minimalad_win32::shell::{COINIT_APARTMENTTHREADED, ComApartment, known_folder, open, show_in_explorer};
use windows::Win32::UI::Shell::{FOLDERID_Downloads, FOLDERID_LocalAppData, FOLDERID_Profile, FOLDERID_ProgramFiles};

/// Changed only by a scan or a deletion, for a few milliseconds at a time.
#[derive(Clone)]
pub(super) struct Shared(Arc<RwLock<DiskScanTree>>);

impl Shared {
    pub fn new(tree: DiskScanTree) -> Self {
        Self(Arc::new(RwLock::new(tree)))
    }
    pub fn read(&self) -> RwLockReadGuard<'_, DiskScanTree> {
        self.0.read().unwrap_or_else(PoisonError::into_inner)
    }
    pub fn write(&self) -> RwLockWriteGuard<'_, DiskScanTree> {
        self.0.write().unwrap_or_else(PoisonError::into_inner)
    }
    pub fn is(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

pub(super) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What can be scanned with one click.
#[derive(Default)]
pub(super) struct Places {
    pub volumes: Vec<DiskVolume>,
    pub folders: Vec<PathBuf>,
}

impl Places {
    pub fn read() -> Self {
        let folders = [FOLDERID_Profile, FOLDERID_Downloads, FOLDERID_LocalAppData, FOLDERID_ProgramFiles];
        Self {
            volumes: DiskVolume::read_all(),
            folders: folders.iter().filter_map(known_folder).filter(|f| f.is_dir()).collect(),
        }
    }
}

pub(super) enum Scanned {
    New(Box<DiskScanTree>),
    /// A folder of this tree was brought up to date.
    Folder(Shared, NodeId, std::time::Duration),
    /// Stopped, so the old numbers of the folder stay.
    Kept,
    Failed(String),
}

pub(super) fn scan_all(
    path: &Path,
    folder: Option<(Shared, NodeId)>,
    control: &ScanControl,
    progress: &(dyn Fn(ScanProgress) + Sync),
) -> (Scanned, Places) {
    let result = match (scan(path, control, Some(progress)), folder) {
        (Err(error), _) => Scanned::Failed(error.to_string()),
        (Ok(tree), None) => Scanned::New(Box::new(tree)),
        (Ok(tree), Some(_)) if tree.was_cancelled() => Scanned::Kept,
        (Ok(part), Some((tree, index))) => match tree.write().replace(index, &part) {
            Ok(()) => Scanned::Folder(tree.clone(), index, part.duration()),
            Err(_) => Scanned::Failed(ScanError::TooLarge.to_string()),
        },
    };
    (result, Places::read())
}

#[derive(Default)]
pub(super) struct Deleted {
    pub deleted: usize,
    pub failed: usize,
    pub cancelled: bool,
    pub bytes: u64,
    pub reason: String,
    pub places: Places,
}

/// Deletes one after the other. The user has confirmed exactly these.
pub(super) fn delete_all(
    tree: &Shared,
    targets: &[NodeId],
    to_recycle_bin: bool,
    owner: isize,
    current: &Mutex<String>,
    waker: &Waker,
) -> Deleted {
    let mut out = Deleted::default();
    for index in targets {
        let (path, node) = {
            let tree = tree.read();
            (tree.path_of(*index), tree.node(*index))
        };
        *lock(current) = path.display().to_string();
        waker.wake();
        let result = if to_recycle_bin { recycle(&path, owner) } else { delete(&path) };
        if result.status == DiskDeleteStatus::Deleted {
            out.deleted += 1;
            out.bytes += node.allocated;
            tree.write().remove(*index);
            continue;
        }
        if node.is_folder && !node.is_link {
            // A part may be gone, so look again instead of guessing.
            if let Ok(left) = scan(&path, &ScanControl::new(), None) {
                out.bytes += node.allocated.saturating_sub(left.allocated(ROOT));
                let _ = tree.write().replace(*index, &left);
            }
        }
        if result.status == DiskDeleteStatus::Cancelled {
            out.cancelled = true;
            break;
        }
        out.failed += 1;
        if out.reason.is_empty() {
            out.reason = result.message.or(result.status.text_key().map(|k| t(k).into())).unwrap_or_default();
        }
    }
    out.places = Places::read();
    out
}

/// Like a double click in Explorer. Returns the key of a text for the status line when it did not work.
pub(super) fn open_path(path: &Path) -> Option<&'static str> {
    if std::fs::symlink_metadata(path).is_err() {
        return Some("DiskGone");
    }
    let _com = ComApartment::new(COINIT_APARTMENTTHREADED);
    (!path.to_str().is_some_and(open)).then_some("DiskOpenFailed")
}

/// Returns the key of a text for the status line when it did not work.
pub(super) fn reveal(path: &Path, is_root: bool) -> Option<&'static str> {
    if std::fs::symlink_metadata(path).is_err() {
        return Some("DiskGone");
    }
    let _com = ComApartment::new(COINIT_APARTMENTTHREADED);
    let done = if is_root { path.to_str().is_some_and(open) } else { show_in_explorer(path) };
    (!done).then_some("DiskRevealFailed")
}
