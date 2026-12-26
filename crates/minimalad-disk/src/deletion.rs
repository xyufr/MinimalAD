//! Deletes files and folders that the user has selected and confirmed. Links are removed, never followed.

use std::ffi::OsStr;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use minimalad_win32::shell::{COINIT_APARTMENTTHREADED, ComApartment, known_folder};
use windows::Win32::Foundation::{ERROR_CANCELLED, ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, HWND, WIN32_ERROR};
use windows::Win32::Globalization::{CSTR_EQUAL, CompareStringOrdinal};
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::SystemInformation::GetSystemWindowsDirectoryW;
use windows::Win32::UI::Shell::*;
use windows::core::{Error, PCWSTR};

use crate::directory::{Folder, Listing, Reader, long_path, win32_code};

const MAX_RECYCLE_PATH: usize = 259;
/// `DE_OPCANCELLED`, one of the codes of the shell that are not Windows errors.
const OPERATION_CANCELLED: i32 = 0x75;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiskDeleteStatus {
    Deleted,
    /// The user said no in a window of Windows itself.
    Cancelled,
    Protected,
    /// The recycle bin does not take paths of this length.
    PathTooLong,
    /// Of a folder, a part may be gone.
    Failed,
}

impl DiskDeleteStatus {
    /// The explanation for the statuses that are a failure.
    pub fn text_key(self) -> Option<&'static str> {
        match self {
            DiskDeleteStatus::Protected => Some("DiskDelete_Protected"),
            DiskDeleteStatus::PathTooLong => Some("DiskDelete_PathTooLong"),
            DiskDeleteStatus::Failed => Some("DiskDelete_Failed"),
            DiskDeleteStatus::Deleted | DiskDeleteStatus::Cancelled => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiskDeleteResult {
    pub status: DiskDeleteStatus,
    /// The path and the reason from Windows, if there is one.
    pub message: Option<String>,
}

impl From<DiskDeleteStatus> for DiskDeleteResult {
    fn from(status: DiskDeleteStatus) -> Self {
        Self { status, message: None }
    }
}

struct Rules {
    /// Nothing inside these can be deleted here.
    trees: Vec<Vec<u16>>,
    /// These cannot be deleted themselves, but files and folders inside them can.
    folders: Vec<Vec<u16>>,
}

/// In the root of any drive.
const PROTECTED_NAMES: [&str; 5] =
    ["$Recycle.Bin", "System Volume Information", "pagefile.sys", "hiberfil.sys", "swapfile.sys"];

fn rules() -> &'static Rules {
    static RULES: OnceLock<Rules> = OnceLock::new();
    RULES.get_or_init(|| {
        let windows = windows_folder();
        let drive = PathBuf::from(windows.ancestors().last().unwrap_or(Path::new(r"C:\")));
        let programs = known_folder(&FOLDERID_ProgramFiles);
        let profile = known_folder(&FOLDERID_Profile);
        let on_drive = |name: &str| Some(drive.join(name));
        let units = |paths: Vec<Option<PathBuf>>| {
            // Without folders that this PC does not have.
            paths.into_iter().flatten().filter(|p| p.is_absolute()).map(|p| p.as_os_str().encode_wide().collect())
        };
        Rules {
            trees: units(vec![
                Some(windows.clone()),
                known_folder(&FOLDERID_Windows),
                programs.as_ref().map(|p| p.join("WindowsApps")),
                on_drive("Boot"),
                on_drive("EFI"),
                on_drive("Recovery"),
                on_drive("bootmgr"),
                on_drive("BOOTNXT"),
            ])
            .collect(),
            folders: units(vec![
                programs,
                known_folder(&FOLDERID_ProgramFilesX86),
                known_folder(&FOLDERID_ProgramFilesCommon),
                known_folder(&FOLDERID_ProgramFilesCommonX86),
                known_folder(&FOLDERID_ProgramData),
                on_drive("Users"),
                profile.as_ref().map(|p| p.join(r"AppData\LocalLow")),
                profile,
                known_folder(&FOLDERID_RoamingAppData),
                known_folder(&FOLDERID_LocalAppData),
            ])
            .collect(),
        }
    })
}

/// Never fails in practice; the fallback protects the usual place.
fn windows_folder() -> PathBuf {
    let mut buffer = [0u16; 261];
    // SAFETY: the slice carries its own length.
    let length = unsafe { GetSystemWindowsDirectoryW(Some(&mut buffer)) } as usize;
    if length == 0 || length >= buffer.len() {
        return r"C:\Windows".into();
    }
    std::ffi::OsString::from_wide(&buffer[..length]).into()
}

/// Whether Windows or the user's profile needs the path, or something inside it. Also true for anything that is not a
/// plain full path as [`DiskScanTree::path_of`](crate::DiskScanTree::path_of) returns it.
pub fn is_protected(path: &Path) -> bool {
    const SEPARATOR: u16 = b'\\' as u16;
    let mut units: Vec<u16> = path.as_os_str().encode_wide().collect();
    if units.last() == Some(&SEPARATOR) {
        units.pop();
    }
    let is_drive = units.len() >= 2
        && units[1] == u16::from(b':')
        && u8::try_from(units[0]).is_ok_and(|c| c.is_ascii_alphabetic());
    let root = if is_drive {
        2
    } else if units.starts_with(&[SEPARATOR, SEPARATOR])
        && !units.get(2).is_some_and(|c| b"?.".map(u16::from).contains(c))
    {
        // The server and the share.
        let mut separators = units.iter().enumerate().skip(2).filter(|(_, c)| **c == SEPARATOR);
        match (separators.next(), separators.next()) {
            (Some(_), Some((end, _))) => end,
            _ => return true,
        }
    } else {
        return true;
    };
    if units.len() <= root + 1 || units[root] != SEPARATOR {
        return true;
    }
    // Other spellings of a path would get around the comparisons below.
    let dots = |part: &[u16]| part.is_empty() || part.iter().all(|c| *c == u16::from(b'.'));
    if units.contains(&u16::from(b'/')) || units[root + 1..].split(|c| *c == SEPARATOR).any(dots) {
        return true;
    }
    let first = units[root + 1..].split(|c| *c == SEPARATOR).next().unwrap_or_default();
    let rules = rules();
    PROTECTED_NAMES.iter().any(|n| equal(first, &n.encode_utf16().collect::<Vec<_>>()))
        || rules.trees.iter().any(|t| is_inside(&units, t) || is_inside(t, &units))
        || rules.folders.iter().any(|f| is_inside(f, &units))
}

/// Compares like the file system does.
fn equal(a: &[u16], b: &[u16]) -> bool {
    // SAFETY: both slices carry their length.
    a.len() == b.len() && unsafe { CompareStringOrdinal(a, b, true) } == CSTR_EQUAL
}

fn is_inside(path: &[u16], folder: &[u16]) -> bool {
    path.len() >= folder.len()
        && equal(&path[..folder.len()], folder)
        && path.get(folder.len()).is_none_or(|c| *c == u16::from(b'\\'))
}

/// Moves to the recycle bin. Windows shows its own windows on top of the owner: for progress, for administrator
/// approval, and before it deletes something for good that is too large for the recycle bin.
///
/// `owner` is the window handle as a number, or 0. Blocks until Windows is done.
pub fn recycle(path: &Path, owner: isize) -> DiskDeleteResult {
    if is_protected(path) {
        return DiskDeleteStatus::Protected.into();
    }
    if path.as_os_str().encode_wide().count() > MAX_RECYCLE_PATH {
        return DiskDeleteStatus::PathTooLong.into();
    }
    // The shell needs a thread of this kind.
    let status = std::thread::scope(|scope| {
        std::thread::Builder::new()
            .name("recycle".into())
            .spawn_scoped(scope, || recycle_here(path, owner))
            .map(|t| t.join())
    });
    match status {
        Ok(Ok(status)) => status.into(),
        _ => DiskDeleteStatus::Failed.into(),
    }
}

fn recycle_here(path: &Path, owner: isize) -> DiskDeleteStatus {
    let _com = ComApartment::new(COINIT_APARTMENTTHREADED);
    // A list of paths, which ends with an empty one.
    let from: Vec<u16> = path.as_os_str().encode_wide().chain([0, 0]).collect();
    let mut operation = SHFILEOPSTRUCTW {
        hwnd: HWND(owner as *mut _),
        wFunc: FO_DELETE,
        pFrom: PCWSTR(from.as_ptr()),
        // Without the last flag, files that are too large for the recycle bin would be gone without a word.
        fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_WANTNUKEWARNING).0 as u16,
        ..Default::default()
    };
    // SAFETY: the list of paths lives until the call returns.
    let error = unsafe { SHFileOperationW(&mut operation) };
    if !exists(path) {
        DiskDeleteStatus::Deleted
    } else if operation.fAnyOperationsAborted.as_bool()
        || error == OPERATION_CANCELLED
        || error == ERROR_CANCELLED.0 as i32
    {
        DiskDeleteStatus::Cancelled
    } else {
        DiskDeleteStatus::Failed
    }
}

/// Deletes for good. In a folder, files that cannot be deleted do not stop the others.
pub fn delete(path: &Path) -> DiskDeleteResult {
    if is_protected(path) {
        return DiskDeleteStatus::Protected.into();
    }
    let mut message = None;
    match attributes(path) {
        Err(ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND) => {} // Already gone.
        Err(error) => message = Some(describe(path, error)),
        Ok(attributes) if !attributes.contains(FILE_ATTRIBUTE_DIRECTORY) => {
            delete_item(path, false, attributes.contains(FILE_ATTRIBUTE_READONLY), &mut message);
        }
        Ok(attributes) => {
            let Some(is_link) = is_link(path) else { return DiskDeleteStatus::Failed.into() };
            delete_folder(path, is_link, attributes.contains(FILE_ATTRIBUTE_READONLY), &mut message);
        }
    }
    if exists(path) {
        DiskDeleteResult { status: DiskDeleteStatus::Failed, message }
    } else {
        DiskDeleteStatus::Deleted.into()
    }
}

/// The parent folder knows whether a folder is a link. `None` when it does not list the folder.
fn is_link(path: &Path) -> Option<bool> {
    let parent = Folder::open(path.parent()?, true).ok()?;
    let mut listing = Listing::default();
    // After an error, the folder can still be among the entries that were read.
    let _ = Reader::new().read(&parent, &mut listing, || false);
    let name: Vec<u16> = path.file_name()?.encode_wide().collect();
    let found = listing.items.iter().find(|i| equal(&listing.name(i).encode_wide().collect::<Vec<_>>(), &name));
    found.map(|i| i.is_link)
}

fn delete_folder(path: &Path, is_link: bool, is_read_only: bool, message: &mut Option<String>) {
    /// A folder is deleted after everything that was found in it.
    enum Step {
        Empty(PathBuf),
        Remove(PathBuf, bool),
    }
    let mut steps = vec![Step::Remove(path.to_owned(), is_read_only)];
    if !is_link {
        steps.push(Step::Empty(path.to_owned()));
    }
    let mut reader = Reader::new();
    let mut listing = Listing::default();
    while let Some(step) = steps.pop() {
        let folder = match step {
            Step::Remove(folder, is_read_only) => {
                delete_item(&folder, true, is_read_only, message);
                continue;
            }
            Step::Empty(folder) => folder,
        };
        listing.clear();
        // Closed again before the folder is deleted.
        let read = Folder::open(&folder, false).and_then(|f| reader.read(&f, &mut listing, || false));
        if let Err(error) = read {
            message.get_or_insert_with(|| describe(&folder, error));
        }
        for item in &listing.items {
            let child = join(&folder, listing.name(item));
            if !item.is_folder {
                delete_item(&child, false, item.is_read_only, message);
                continue;
            }
            steps.push(Step::Remove(child.clone(), item.is_read_only));
            if !item.is_link {
                steps.push(Step::Empty(child));
            }
        }
    }
}

fn delete_item(path: &Path, is_folder: bool, is_read_only: bool, message: &mut Option<String>) {
    let long = PathBuf::from(std::ffi::OsString::from_wide(long_path(path).split_last().map_or(&[], |(_, p)| p)));
    let delete = || -> std::io::Result<()> {
        if is_read_only {
            clear_read_only(&long)?;
        }
        if is_folder { std::fs::remove_dir(&long) } else { std::fs::remove_file(&long) }
    };
    match delete() {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {} // Already gone.
        Err(error) => {
            // The first problem is the cause; the folders above it then fail as well.
            message.get_or_insert_with(|| describe(path, WIN32_ERROR(error.raw_os_error().unwrap_or_default() as u32)));
        }
    }
}

/// Of the item itself, also when it is a link.
fn clear_read_only(path: &Path) -> std::io::Result<()> {
    let attributes = std::fs::symlink_metadata(path)?.file_attributes() & !FILE_ATTRIBUTE_READONLY.0;
    let path = minimalad_win32::wide(path);
    // SAFETY: the path is null-terminated.
    unsafe { SetFileAttributesW(PCWSTR(path.as_ptr()), FILE_FLAGS_AND_ATTRIBUTES(attributes)) }.map_err(Into::into)
}

/// Put together by hand, because `Path::join` gives some names a meaning.
fn join(folder: &Path, name: &OsStr) -> PathBuf {
    let mut path = folder.as_os_str().to_owned();
    path.push("\\");
    path.push(name);
    path.into()
}

fn describe(path: &Path, error: WIN32_ERROR) -> String {
    format!("{}: {}", path.display(), Error::from(error).message())
}

fn attributes(path: &Path) -> Result<FILE_FLAGS_AND_ATTRIBUTES, WIN32_ERROR> {
    let path = long_path(path);
    // SAFETY: the path is null-terminated.
    match unsafe { GetFileAttributesW(PCWSTR(path.as_ptr())) } {
        INVALID_FILE_ATTRIBUTES => Err(win32_code(&Error::from_thread())),
        attributes => Ok(FILE_FLAGS_AND_ATTRIBUTES(attributes)),
    }
}

/// Also true for links whose target is missing, and for what cannot be looked at.
fn exists(path: &Path) -> bool {
    !matches!(attributes(path), Err(ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND))
}
