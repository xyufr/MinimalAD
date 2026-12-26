//! The current user's recycle bin on all drives, read and emptied by Windows itself.

use windows::Win32::UI::Shell::{
    SHERB_NOCONFIRMATION, SHERB_NOPROGRESSUI, SHERB_NOSOUND, SHEmptyRecycleBinW, SHQUERYRBINFO, SHQueryRecycleBinW,
};
use windows::core::PCWSTR;

use crate::model::{CleanupCategory, CleanupResult, CleanupStatus};

pub(crate) fn run(delete: bool) -> CleanupResult {
    let result = |status, files, bytes, denied| CleanupResult {
        files,
        bytes,
        denied,
        ..CleanupResult::new(CleanupCategory::RecycleBin, status)
    };
    let Some((files, bytes)) = query() else { return result(CleanupStatus::Failed, 0, 0, 0) };
    if !delete || files == 0 {
        return result(CleanupStatus::Done, files, bytes, 0);
    }
    // SAFETY: without a path, this means all drives.
    let emptied =
        unsafe { SHEmptyRecycleBinW(None, PCWSTR::null(), SHERB_NOCONFIRMATION | SHERB_NOPROGRESSUI | SHERB_NOSOUND) };
    let Some((files_left, bytes_left)) = query() else { return result(CleanupStatus::Failed, 0, 0, 0) };
    let deleted = files.saturating_sub(files_left);
    let status = if emptied.is_err() && deleted == 0 { CleanupStatus::Failed } else { CleanupStatus::Done };
    result(status, deleted, bytes.saturating_sub(bytes_left), files_left)
}

/// Items and bytes.
fn query() -> Option<(u64, u64)> {
    let mut info = SHQUERYRBINFO { cbSize: size_of::<SHQUERYRBINFO>() as u32, ..Default::default() };
    // SAFETY: the structure states its size and lives until the call returns.
    unsafe { SHQueryRecycleBinW(PCWSTR::null(), &mut info) }.ok()?;
    Some((info.i64NumItems.max(0) as u64, info.i64Size.max(0) as u64))
}
