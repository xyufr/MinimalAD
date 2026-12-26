//! Deletes single files through an open handle. All checks and the deletion apply to the file that was opened, so
//! replacing a folder with a link in between cannot redirect the deletion to another place.

use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use minimalad_win32::OwnedHandle;
use windows::Win32::Foundation::{
    ERROR_FILE_NOT_FOUND, ERROR_LOCK_VIOLATION, ERROR_PATH_NOT_FOUND, ERROR_SHARING_VIOLATION, FILETIME,
};
use windows::Win32::Globalization::{CSTR_EQUAL, CompareStringOrdinal};
use windows::Win32::Storage::FileSystem::*;
use windows::core::{Error, PCWSTR};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FileOutcome {
    Done,
    Missing,
    Recent,
    InUse,
    Denied,
    /// A link, or a path that leads through one.
    Link,
}

/// The form of a path that Windows takes literally: no length limit, and `..` does not lead anywhere.
pub(crate) fn literal(path: &Path) -> Vec<u16> {
    r"\\?\".encode_utf16().chain(path.as_os_str().encode_wide()).collect()
}

fn open(
    path: &Path,
    access: FILE_ACCESS_RIGHTS,
    share: FILE_SHARE_MODE,
    folder: bool,
) -> Result<OwnedHandle, FileOutcome> {
    let path: Vec<u16> = literal(path).into_iter().chain([0]).collect();
    let folder = if folder { FILE_FLAG_BACKUP_SEMANTICS } else { FILE_FLAGS_AND_ATTRIBUTES(0) };
    // SAFETY: the path is null-terminated and the handle is owned right away.
    let handle = unsafe {
        CreateFileW(
            PCWSTR(path.as_ptr()),
            access.0,
            share,
            None,
            OPEN_EXISTING,
            // A link is opened itself, not what it points to.
            FILE_FLAG_OPEN_REPARSE_POINT | folder,
            None,
        )
        .map(|h| OwnedHandle::new(h))
    };
    match handle {
        Ok(handle) => handle.ok_or(FileOutcome::Denied),
        Err(error) => Err(from_error(&error)),
    }
}

fn from_error(error: &Error) -> FileOutcome {
    let is = |codes: [windows::Win32::Foundation::WIN32_ERROR; 2]| codes.iter().any(|c| c.to_hresult() == error.code());
    if is([ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND]) {
        FileOutcome::Missing
    } else if is([ERROR_SHARING_VIOLATION, ERROR_LOCK_VIOLATION]) {
        FileOutcome::InUse
    } else {
        FileOutcome::Denied
    }
}

/// Whether what was opened is no link and really is where the path says.
fn check_place(handle: &OwnedHandle, path: &Path) -> Result<BY_HANDLE_FILE_INFORMATION, FileOutcome> {
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the output lives until the call returns.
    unsafe { GetFileInformationByHandle(handle.raw(), &mut info) }.map_err(|_| FileOutcome::Denied)?;
    if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
        return Err(FileOutcome::Link);
    }
    let expected = literal(path);
    let mut buffer = vec![0u16; expected.len() + 260];
    // SAFETY: the slice carries its own length.
    let length = unsafe { GetFinalPathNameByHandleW(handle.raw(), &mut buffer, FILE_NAME_NORMALIZED) } as usize;
    if length == 0 {
        return Err(FileOutcome::Denied);
    }
    // SAFETY: both slices carry their length.
    let same =
        length == expected.len() && unsafe { CompareStringOrdinal(&buffer[..length], &expected, true) } == CSTR_EQUAL;
    if same { Ok(info) } else { Err(FileOutcome::Link) }
}

/// Whether a folder exists and is reached without any link.
pub(crate) fn check_folder(path: &Path) -> FileOutcome {
    open(path, FILE_READ_ATTRIBUTES, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, true)
        .and_then(|handle| check_place(&handle, path))
        .map_or_else(|outcome| outcome, |_| FileOutcome::Done)
}

pub(crate) enum Mode {
    /// Only finds out whether the file could be deleted, and keeps it.
    Try,
    Commit,
}

/// Deletes a file that no program has open, and returns the space that is freed. `cutoff` is a UTC file time; a file
/// that was created or changed after it stays.
pub(crate) fn delete(path: &Path, cutoff: i64, mode: Mode) -> Result<u64, FileOutcome> {
    // Sharing nothing makes this fail when anyone has the file open.
    let handle = open(path, DELETE | FILE_READ_ATTRIBUTES, FILE_SHARE_NONE, false)?;
    let info = check_place(&handle, path)?;
    if filetime(info.ftCreationTime).max(filetime(info.ftLastWriteTime)) > cutoff {
        return Err(FileOutcome::Recent);
    }
    if !set_delete(&handle, true) {
        // Windows also refuses this for programs and libraries that are running.
        let read_only = info.dwFileAttributes & FILE_ATTRIBUTE_READONLY.0 != 0;
        return Err(if read_only { FileOutcome::Denied } else { FileOutcome::InUse });
    }
    if let Mode::Try = mode {
        set_delete(&handle, false);
        return Ok(0);
    }
    // With another hard link the content stays on the disk.
    Ok(if info.nNumberOfLinks > 1 { 0 } else { u64::from(info.nFileSizeHigh) << 32 | u64::from(info.nFileSizeLow) })
}

pub(crate) fn delete_empty_folder(path: &Path) {
    let share = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;
    let Ok(handle) = open(path, DELETE | FILE_READ_ATTRIBUTES, share, true) else { return };
    if check_place(&handle, path).is_ok_and(|i| i.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY.0 != 0) {
        // Windows refuses this while the folder has content.
        set_delete(&handle, true);
    }
}

fn set_delete(handle: &OwnedHandle, delete: bool) -> bool {
    let info = FILE_DISPOSITION_INFO { DeleteFile: delete.into() };
    // SAFETY: the structure belongs to this information class and is passed with its size.
    unsafe {
        SetFileInformationByHandle(
            handle.raw(),
            FileDispositionInfo,
            (&raw const info).cast(),
            size_of::<FILE_DISPOSITION_INFO>() as u32,
        )
    }
    .is_ok()
}

fn filetime(time: FILETIME) -> i64 {
    i64::from(time.dwHighDateTime) << 32 | i64::from(time.dwLowDateTime)
}
