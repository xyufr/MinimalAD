//! The fixed list of places that can be cleaned. Paths come from Windows itself and not from variables such as TEMP,
//! which can point anywhere.

use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use minimalad_core::time::Ticks;
use minimalad_win32::process::is_elevated;
use minimalad_win32::registry::{Hive, Key, View};
use minimalad_win32::shell::known_folder;
use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND};
use windows::Win32::System::Registry::KEY_READ;
use windows::Win32::UI::Shell::{FOLDERID_LocalAppData, FOLDERID_ProgramData, FOLDERID_Windows};

use crate::model::{CleanupCategory, CleanupResult, CleanupRoot, CleanupStatus};
use crate::recycle_bin;
use crate::run::CleanupRun;

pub const TEMP_AGE: Duration = Duration::from_secs(24 * 3600);
pub const UPDATE_AGE: Duration = Duration::from_secs(7 * 24 * 3600);

/// The folders of a category. Empty for the recycle bin, which Windows empties itself.
pub fn roots(category: CleanupCategory) -> io::Result<Vec<CleanupRoot>> {
    let folder = |id| {
        known_folder(id)
            .filter(|p| p.is_absolute() && p.parent().is_some())
            .ok_or_else(|| io::Error::other("Windows did not return its folders."))
    };
    let local: PathBuf = folder(&FOLDERID_LocalAppData)?;
    let windows = folder(&FOLDERID_Windows)?;
    let program_data = folder(&FOLDERID_ProgramData)?;
    let dumps = |path, pattern| CleanupRoot {
        pattern,
        subfolders: false,
        keep_together: false,
        ..CleanupRoot::new(path, TEMP_AGE)
    };
    let temp = |path| CleanupRoot::new(path, TEMP_AGE);
    Ok(match category {
        CleanupCategory::UserTemp => vec![temp(local.join("Temp"))],
        // Rebuilt on demand, so the age does not matter.
        CleanupCategory::Thumbnails => vec![CleanupRoot {
            minimum_age: Duration::ZERO,
            ..dumps(local.join(r"Microsoft\Windows\Explorer"), "thumbcache_*.db")
        }],
        CleanupCategory::WindowsTemp => vec![temp(windows.join("Temp"))],
        CleanupCategory::UserCrashReports => vec![
            dumps(local.join("CrashDumps"), "*.dmp"),
            temp(local.join(r"Microsoft\Windows\WER\ReportArchive")),
            temp(local.join(r"Microsoft\Windows\WER\ReportQueue")),
        ],
        CleanupCategory::SystemCrashReports => vec![
            dumps(windows.clone(), "MEMORY.DMP"),
            dumps(windows.join("Minidump"), "*.dmp"),
            // Windows sets up the folders in here, so only their files go.
            CleanupRoot { subfolders: true, ..dumps(windows.join("LiveKernelReports"), "*.dmp") },
            temp(program_data.join(r"Microsoft\Windows\WER\ReportArchive")),
            temp(program_data.join(r"Microsoft\Windows\WER\ReportQueue")),
        ],
        CleanupCategory::UpdateDownloads => {
            vec![CleanupRoot::new(windows.join(r"SoftwareDistribution\Download"), UPDATE_AGE)]
        }
        CleanupCategory::RecycleBin => Vec::new(),
    })
}

/// Reads what can be deleted and changes nothing.
pub fn scan(category: CleanupCategory, progress: &mut dyn FnMut(&CleanupResult), cancel: &AtomicBool) -> CleanupResult {
    execute(category, false, progress, cancel)
}

/// Permanently deletes the content of a category. Only for categories the user has confirmed.
pub fn clean(
    category: CleanupCategory,
    progress: &mut dyn FnMut(&CleanupResult),
    cancel: &AtomicBool,
) -> CleanupResult {
    execute(category, true, progress, cancel)
}

fn execute(
    category: CleanupCategory,
    delete: bool,
    progress: &mut dyn FnMut(&CleanupResult),
    cancel: &AtomicBool,
) -> CleanupResult {
    if cancel.load(Ordering::Relaxed) {
        return CleanupResult::new(category, CleanupStatus::Cancelled);
    }
    if category == CleanupCategory::RecycleBin {
        return recycle_bin::run(delete);
    }
    if category == CleanupCategory::UpdateDownloads {
        match is_update_waiting_for_restart() {
            Ok(false) => {}
            Ok(true) => return CleanupResult::new(category, CleanupStatus::WaitingForRestart),
            Err(_) => return CleanupResult::new(category, CleanupStatus::Failed),
        }
    }
    let Ok(roots) = roots(category) else { return CleanupResult::new(category, CleanupStatus::Failed) };
    let result = CleanupRun::new(category, delete, Ticks::now(), progress, cancel).execute(&roots);
    // Part of the content is hidden, so the numbers would be too low.
    if !delete && result.status == CleanupStatus::Done && result.denied > 0 && category.needs_admin() && !is_elevated()
    {
        return CleanupResult::new(category, CleanupStatus::NeedsAdmin);
    }
    result
}

/// An error means that it is not known, in which case nothing may be deleted.
fn is_update_waiting_for_restart() -> windows::core::Result<bool> {
    for key in [
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\WindowsUpdate\Auto Update\RebootRequired",
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\Component Based Servicing\RebootPending",
    ] {
        match Key::open_with(Hive::LocalMachine, key, KEY_READ, View::Default) {
            Ok(_) => return Ok(true),
            Err(e) if [ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND].iter().any(|c| e.code() == c.to_hresult()) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(false)
}
