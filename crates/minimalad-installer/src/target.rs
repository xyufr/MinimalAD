//! Checks the folder MinimalAD is installed to. The service in it runs as SYSTEM, so a bad folder is a security hole.

use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::MetadataExt;
use std::path::{Component, Path, PathBuf, Prefix};

use minimalad_win32::shell::known_folder;
use minimalad_win32::wide;
use windows::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_REPARSE_POINT, GetDriveTypeW};
use windows::Win32::UI::Shell::{
    FOLDERID_Profile, FOLDERID_ProgramData, FOLDERID_ProgramFiles, FOLDERID_ProgramFilesX86, FOLDERID_UserProfiles,
    FOLDERID_Windows,
};
use windows::core::PCWSTR;

use crate::security::FolderSecurity;
use crate::{PROGRAM_NAME, SERVICE_FOLDER, SERVICE_PROGRAM_NAME};

const MAX_LENGTH: usize = 180;
const DRIVE_FIXED: u32 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum PathProblem {
    /// Not a full path on a lettered drive, for example a network path.
    NotAbsolute,
    InvalidName,
    TooLong,
    DriveRoot,
    SystemFolder,
    /// Removable and network drives can disappear, and carry no reliable permissions.
    NotFixedDrive,
    /// A junction or symbolic link is part of the path.
    Link,
    /// The folder holds files of something else.
    NotEmpty,
    /// People without administrator rights could replace the service program.
    UserWritable,
    Unreadable,
}

impl std::fmt::Display for PathProblem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::NotAbsolute => "Enter a full path on a local drive, such as C:\\Program Files\\MinimalAD.",
            Self::InvalidName => "The path contains characters that are not allowed.",
            Self::TooLong => "The path is too long.",
            Self::DriveRoot => "Choose a folder, not a whole drive.",
            Self::SystemFolder => "This folder belongs to Windows. Choose a folder of its own for MinimalAD.",
            Self::NotFixedDrive => "Choose a folder on an internal drive.",
            Self::Link => "The path contains a link to another place. Choose the real folder.",
            Self::NotEmpty => "The folder contains other files. Choose an empty folder.",
            Self::UserWritable => {
                "Every user can change files in this folder, which is not safe for a Windows service. \
                 Choose a folder in Program Files."
            }
            Self::Unreadable => "The folder cannot be checked.",
        })
    }
}

/// Folders that must stay out of it.
pub struct SystemFolders {
    /// Neither these nor anything in them.
    pub closed: Vec<PathBuf>,
    /// Not these and nothing above them, but folders in them are fine.
    pub roots: Vec<PathBuf>,
    /// Whether removable drives are refused. Tests may run from one.
    pub fixed_drives_only: bool,
}

impl SystemFolders {
    pub fn of_this_pc() -> Self {
        let find = |ids: &[&windows::core::GUID]| ids.iter().filter_map(|id| known_folder(id)).collect::<Vec<_>>();
        Self {
            closed: find(&[&FOLDERID_Windows]),
            roots: find(&[
                &FOLDERID_ProgramFiles,
                &FOLDERID_ProgramFilesX86,
                &FOLDERID_ProgramData,
                &FOLDERID_UserProfiles,
                &FOLDERID_Profile,
            ]),
            fixed_drives_only: true,
        }
    }
}

fn key(path: &Path) -> String {
    path.to_string_lossy().trim_end_matches('\\').to_lowercase()
}

/// Compares whole folder names without regard to case. A folder contains itself.
pub(crate) fn contains(folder: &Path, path: &Path) -> bool {
    let (folder, path) = (key(folder), key(path));
    path == folder || path.strip_prefix(&folder).is_some_and(|rest| rest.starts_with('\\'))
}

pub(crate) fn is_link(path: &Path) -> std::io::Result<bool> {
    Ok(std::fs::symlink_metadata(path)?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0)
}

/// The path without any judgement about the folder itself: absolute, on a drive, plain names, no links, not a system
/// folder. Also used before uninstalling.
pub(crate) fn check_shape(path: &Path, folders: &SystemFolders) -> Result<PathBuf, PathProblem> {
    let text = path.to_str().ok_or(PathProblem::InvalidName)?;
    let bytes = text.as_bytes();
    if bytes.len() < 3 || !bytes[0].is_ascii_alphabetic() || bytes[1] != b':' || !matches!(bytes[2], b'\\' | b'/') {
        return Err(PathProblem::NotAbsolute);
    }
    // Checked before Windows cleans the path up, which would hide "..", and dots and blanks at the end of names.
    for name in text[3..].split(['\\', '/']).filter(|n| !n.is_empty()) {
        // The percent sign would be special for the command that deletes the program after uninstalling.
        let bad = |c: char| c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*' | '%');
        if name.contains(bad) || name.ends_with(['.', ' ']) || name.starts_with(' ') {
            return Err(PathProblem::InvalidName);
        }
    }
    let full = std::path::absolute(path).map_err(|_| PathProblem::InvalidName)?;
    if !matches!(full.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_))) {
        return Err(PathProblem::NotAbsolute); // Device names such as C:\x\NUL end up here.
    }
    let full = PathBuf::from(full.to_string_lossy().trim_end_matches('\\'));
    if full.components().count() < 3 {
        return Err(PathProblem::DriveRoot);
    }

    // Every part that exists must be a real folder. The last one that exists is then resolved, because short names
    // (PROGRA~1) and SUBST drives are other spellings of a folder.
    let mut existing = None;
    for ancestor in full.ancestors().filter(|a| a.parent().is_some()) {
        match is_link(ancestor) {
            Ok(true) => return Err(PathProblem::Link),
            Ok(false) => {
                existing.get_or_insert(ancestor);
            }
            Err(e) if matches!(e.kind(), std::io::ErrorKind::NotFound) => {}
            Err(_) => return Err(PathProblem::Unreadable),
        }
    }
    let resolved = match existing {
        None => full.clone(),
        Some(existing) => {
            let real = std::fs::canonicalize(existing).map_err(|_| PathProblem::Unreadable)?;
            let real = real.to_str().ok_or(PathProblem::InvalidName)?;
            let real = PathBuf::from(real.strip_prefix(r"\\?\").unwrap_or(real));
            match full.strip_prefix(existing) {
                Ok(rest) if rest.as_os_str().is_empty() => real,
                Ok(rest) => real.join(rest),
                Err(_) => return Err(PathProblem::Unreadable),
            }
        }
    };
    if resolved.components().count() < 3 || resolved.to_string_lossy().starts_with(r"\\") {
        return Err(PathProblem::DriveRoot);
    }
    if resolved.as_os_str().encode_wide().count() > MAX_LENGTH {
        return Err(PathProblem::TooLong);
    }
    if folders.closed.iter().any(|f| contains(f, &resolved)) || folders.roots.iter().any(|f| contains(&resolved, f)) {
        return Err(PathProblem::SystemFolder);
    }
    Ok(resolved)
}

/// True when the folder holds an installation of either edition.
pub(crate) fn is_ours(folder: &Path) -> bool {
    [
        folder.join(PROGRAM_NAME),
        folder.join(SERVICE_FOLDER).join(SERVICE_PROGRAM_NAME),
        folder.join("ui").join(PROGRAM_NAME),
    ]
    .iter()
    .any(|p| p.is_file())
}

/// Checks everything about the folder and returns its real path. Changes nothing.
pub fn check_target(
    path: &Path,
    folders: &SystemFolders,
    security: &dyn FolderSecurity,
) -> Result<PathBuf, PathProblem> {
    let folder = check_shape(path, folders)?;
    if folders.fixed_drives_only {
        let root = wide(folder.ancestors().last().unwrap_or(&folder));
        // SAFETY: the string is null-terminated.
        if unsafe { GetDriveTypeW(PCWSTR(root.as_ptr())) } != DRIVE_FIXED {
            return Err(PathProblem::NotFixedDrive);
        }
    }
    match std::fs::read_dir(&folder) {
        Ok(mut entries) => {
            if entries.next().is_some() && !is_ours(&folder) {
                return Err(PathProblem::NotEmpty);
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return Err(PathProblem::Unreadable), // Also when it is a file.
    }
    let service = folder.join(SERVICE_FOLDER);
    if is_link(&service).unwrap_or(false) {
        return Err(PathProblem::Link);
    }
    match security.only_admins_can_write(&folder) {
        Ok(true) => Ok(folder),
        Ok(false) => Err(PathProblem::UserWritable),
        Err(_) => Err(PathProblem::Unreadable),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{FakeSecurity, TestDir};

    fn folders() -> SystemFolders {
        SystemFolders { fixed_drives_only: false, ..SystemFolders::of_this_pc() }
    }

    fn check(path: &str) -> Result<PathBuf, PathProblem> {
        check_target(Path::new(path), &folders(), &FakeSecurity(true))
    }

    #[test]
    fn accepts_the_default_folder() {
        let default = minimalad_core::paths::program_dir();
        assert_eq!(check(default.to_str().unwrap()), Ok(default.clone()));
        // Other spellings give the same folder.
        let slashes = default.to_string_lossy().replace('\\', "/") + "/";
        assert_eq!(check(&slashes).map(|p| key(&p)), Ok(key(&default)));
    }

    #[test]
    fn refuses_bad_names_and_places() {
        use PathProblem::*;
        for (path, problem) in [
            ("", NotAbsolute),
            ("MinimalAD", NotAbsolute),
            (r"\MinimalAD", NotAbsolute),
            ("C:MinimalAD", NotAbsolute),
            (r"\\server\share\MinimalAD", NotAbsolute),
            (r"\\?\C:\MinimalAD", NotAbsolute),
            (r"\\.\C:\MinimalAD", NotAbsolute),
            (r"C:\", DriveRoot),
            (r"C:\\\", DriveRoot),
            (r"C:\x\..", InvalidName),
            (r"C:\Program Files\MinimalAD\..\..\Windows", InvalidName),
            (r"C:\MinimalAD.", InvalidName),
            (r"C:\MinimalAD ", InvalidName),
            (r"C:\MinimalAD:stream", InvalidName),
            (r#"C:\Minimal"AD"#, InvalidName),
            (r"C:\%TEMP%\MinimalAD", InvalidName),
            (r"C:\Windows", SystemFolder),
            (r"c:\windows\System32\MinimalAD", SystemFolder),
            (r"C:\Program Files", SystemFolder),
            (r"C:\Program Files\", SystemFolder),
            (r"C:\PROGRA~1", SystemFolder),
            (r"C:\ProgramData", SystemFolder),
            (r"C:\Users", SystemFolder),
        ] {
            assert_eq!(check(path), Err(problem), "{path}");
        }
        assert_eq!(check(&format!(r"C:\{}", "a".repeat(200))), Err(TooLong));
        assert!(check(r"C:\x\NUL").is_err());
        // Only whole names count.
        assert!(check(r"C:\WindowsTools\MinimalAD").is_ok());
    }

    #[test]
    fn refuses_foreign_files_links_and_open_folders() {
        let dir = TestDir::new();
        let target = dir.path().join("app");
        let run = |path: &Path, safe| check_target(path, &folders(), &FakeSecurity(safe));
        assert!(run(&target, true).is_ok(), "does not exist yet");
        assert_eq!(run(&target, false), Err(PathProblem::UserWritable));
        std::fs::create_dir(&target).unwrap();
        assert!(run(&target, true).is_ok(), "empty");
        std::fs::write(target.join("thesis.docx"), "x").unwrap();
        assert_eq!(run(&target, true), Err(PathProblem::NotEmpty));
        std::fs::write(target.join(PROGRAM_NAME), "x").unwrap();
        assert!(run(&target, true).is_ok(), "an installation");
        assert_eq!(run(&target.join("thesis.docx"), true), Err(PathProblem::Unreadable));

        let link = dir.path().join("link");
        crate::test_support::junction(&link, &target);
        assert_eq!(run(&link, true), Err(PathProblem::Link));
        assert_eq!(run(&link.join("sub"), true), Err(PathProblem::Link));
        crate::test_support::junction(&target.join(SERVICE_FOLDER), dir.path());
        assert_eq!(run(&target, true), Err(PathProblem::Link));
    }

    #[test]
    fn compares_whole_folder_names() {
        let c = |a: &str, b: &str| contains(Path::new(a), Path::new(b));
        assert!(c(r"C:\A", r"c:\a\b") && c(r"C:\A\", r"C:\A") && c(r"C:\", r"C:\A"));
        assert!(!c(r"C:\A", r"C:\AB") && !c(r"C:\A\b", r"C:\A"));
    }
}
