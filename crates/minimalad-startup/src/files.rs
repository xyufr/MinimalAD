//! Questions about paths and files, answered like Windows and .NET do. Paths are texts here, because they come from
//! texts and are shown.

use minimalad_win32::registry::{Hive, Key};
use minimalad_win32::shell::known_folder;
use minimalad_win32::{from_wide, wide};
use windows::Win32::Foundation::WIN32_ERROR;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::SystemInformation::GetSystemDirectoryW;
use windows::Win32::System::WindowsProgramming::DRIVE_REMOTE;
use windows::Win32::UI::Shell::FOLDERID_Windows;
use windows::core::{Error, PCWSTR};

use crate::command::is_network_path;

pub(crate) const CURRENT_VERSION: &str = r"Software\Microsoft\Windows\CurrentVersion";

const SEPARATORS: [char; 2] = ['\\', '/'];

/// Starts with a drive and a separator, or with two separators.
pub(crate) fn is_fully_qualified(path: &str) -> bool {
    let bytes = path.as_bytes();
    let separator = |i: usize| matches!(bytes.get(i), Some(b'\\' | b'/'));
    separator(0) && (separator(1) || bytes.get(1) == Some(&b'?'))
        || bytes.first().is_some_and(u8::is_ascii_alphabetic) && bytes.get(1) == Some(&b':') && separator(2)
}

pub(crate) fn file_name(path: &str) -> &str {
    path.rsplit(SEPARATORS).next().unwrap_or(path)
}

pub(crate) fn has_extension(path: &str) -> bool {
    file_name(path).rsplit_once('.').is_some_and(|(_, extension)| !extension.is_empty())
}

/// The path without `.` and `..`, and with the real names instead of short ones such as `RUNNER~1`.
pub(crate) fn full_path(path: &str) -> Option<String> {
    let path = std::path::absolute(path).ok()?.to_str()?.to_owned();
    if !path.contains('~') {
        return Some(path);
    }
    // The end of the path may not exist.
    let mut ends = std::iter::once(path.len()).chain(path.rmatch_indices('\\').map(|(i, _)| i)).filter(|end| *end > 2);
    let long = ends.find_map(|end| Some(long_path(&path[..end])? + &path[end..]));
    Some(long.unwrap_or(path))
}

fn long_path(path: &str) -> Option<String> {
    let path = wide(path);
    let mut buffer = vec![0u16; 32_768];
    // SAFETY: the path is null-terminated and the slice carries its own length.
    let length = unsafe { GetLongPathNameW(PCWSTR(path.as_ptr()), Some(&mut buffer)) } as usize;
    (length > 0 && length < buffer.len()).then(|| from_wide(&buffer[..length]))
}

pub(crate) fn attributes(path: &str) -> Result<FILE_FLAGS_AND_ATTRIBUTES, WIN32_ERROR> {
    let path = wide(path);
    // SAFETY: the path is null-terminated.
    match unsafe { GetFileAttributesW(PCWSTR(path.as_ptr())) } {
        INVALID_FILE_ATTRIBUTES => {
            let error = Error::from_thread();
            Err(WIN32_ERROR::from_error(&error).unwrap_or(WIN32_ERROR(u32::MAX)))
        }
        attributes => Ok(FILE_FLAGS_AND_ATTRIBUTES(attributes)),
    }
}

pub(crate) fn file_exists(path: &str) -> bool {
    attributes(path).is_ok_and(|a| !a.contains(FILE_ATTRIBUTE_DIRECTORY))
}

pub(crate) fn is_network_drive(path: &str) -> bool {
    let bytes = path.as_bytes();
    if bytes.get(1) != Some(&b':') {
        return false;
    }
    let root = wide(format!("{}:\\", char::from(bytes[0])));
    // SAFETY: the root is null-terminated.
    unsafe { GetDriveTypeW(PCWSTR(root.as_ptr())) == DRIVE_REMOTE }
}

/// Finds a program given by name only: App Paths, then the Windows folders, then PATH.
pub(crate) fn find_on_path(name: &str) -> Option<String> {
    if name.contains(|c: char| c < ' ' || "\"<>|:*?\\/".contains(c)) {
        return None;
    }
    let file = if has_extension(name) { name.to_owned() } else { format!("{name}.exe") };
    let usable = |path: &str| is_fully_qualified(path) && !is_network_path(path);
    for hive in [Hive::CurrentUser, Hive::LocalMachine] {
        let path = default_value(hive, &format!(r"{CURRENT_VERSION}\App Paths\{file}"));
        if let Some(path) = path.filter(|p| usable(p) && file_exists(p)) {
            return Some(path);
        }
    }
    let windows = known_folder(&FOLDERID_Windows).map(|p| p.display().to_string());
    let path = std::env::var_os("PATH").unwrap_or_default().to_string_lossy().into_owned();
    let folders = system_folder().into_iter().chain(windows).chain(path.split(';').map(|f| f.trim().to_owned()));
    folders
        .filter(|f| usable(f))
        .map(|f| format!(r"{}\{file}", f.trim_end_matches(SEPARATORS)))
        .find(|p| file_exists(p))
}

pub(crate) fn system_folder() -> Option<String> {
    let mut buffer = [0u16; 261];
    // SAFETY: the slice carries its own length.
    let length = unsafe { GetSystemDirectoryW(Some(&mut buffer)) } as usize;
    (length > 0 && length < buffer.len()).then(|| from_wide(&buffer[..length]))
}

/// The unnamed value of a key, without quotes around the whole value.
pub(crate) fn default_value(hive: Hive, path: &str) -> Option<String> {
    let value = Key::open(hive, path)?.value("")?.expanded()?;
    let value = value.trim();
    // Not when only the program is in quotes and arguments follow.
    let inner = value.strip_prefix('"').and_then(|v| v.strip_suffix('"')).filter(|v| !v.contains('"'));
    let value = inner.unwrap_or(value);
    (!value.is_empty()).then(|| value.to_owned())
}

/// The company in the version information of a file. Anyone can write anything there.
pub(crate) fn company_name(path: &str) -> Option<String> {
    let path = wide(path);
    let path = PCWSTR(path.as_ptr());
    let mut ignored = 0;
    // SAFETY: the block is as large as Windows asked for, and all results are copied before it is freed.
    unsafe {
        let size = GetFileVersionInfoSizeExW(FILE_VER_GET_LOCALISED, path, &mut ignored);
        if size == 0 {
            return None;
        }
        let mut block = vec![0u8; size as usize];
        GetFileVersionInfoExW(FILE_VER_GET_LOCALISED, path, None, size, block.as_mut_ptr().cast()).ok()?;
        let query = |name: &str| {
            let name = wide(name);
            let (mut value, mut length) = (std::ptr::null_mut(), 0);
            let found = VerQueryValueW(block.as_ptr().cast(), PCWSTR(name.as_ptr()), &mut value, &mut length);
            (found.as_bool() && !value.is_null() && length > 0).then_some((value, length as usize))
        };
        let language = query(r"\VarFileInfo\Translation").filter(|(_, length)| *length >= 4).map(|(value, _)| {
            let [language, code_page] = value.cast::<[u16; 2]>().read_unaligned();
            format!("{language:04x}{code_page:04x}")
        });
        // The usual languages, for files that do not say which one they have.
        let languages = language.into_iter().chain(["040904b0", "040904e4", "04090000"].map(str::to_owned));
        languages
            .filter_map(|l| {
                let (value, length) = query(&format!(r"\StringFileInfo\{l}\CompanyName"))?;
                let text: Vec<u16> = (0..length).map(|i| value.cast::<u16>().add(i).read_unaligned()).collect();
                Some(from_wide(&text).trim().to_owned())
            })
            .find(|name| !name.is_empty())
    }
}
