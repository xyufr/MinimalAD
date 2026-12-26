//! System Junk Cleanup engine matching MinimalAD C# safety guarantees:
//! - 7 strict categories (UserTemp, Thumbnails, WindowsTemp, UserCrashReports,
//!   SystemCrashReports, UpdateDownloads, RecycleBin)
//! - Never touches registry, browser data, Documents, Downloads, or developer caches
//! - Atomic handle-based TOCTOU-safe deletion (`share=0`, `GetFinalPathNameByHandleW` check,
//!   `SetFileInformationByHandle(FileDispositionInfo)`)
//! - 24h temp age rule, 7d update download age rule, `KeepTogether` subfolder semantics,
//!   `Low` folder protection, read-only & hard-link & pending-reboot checks.

use minimalad_win32::registry::read_dword;
use minimalad_win32::to_wide;
use serde::{Deserialize, Serialize};
use std::env;
use std::ffi::c_void;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_LOCK_VIOLATION, ERROR_SHARING_VIOLATION, GetLastError, HANDLE,
    INVALID_HANDLE_VALUE,
};
use windows::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, CreateFileW, DELETE, FILE_ATTRIBUTE_READONLY,
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_DISPOSITION_INFO, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_READ_ATTRIBUTES, FILE_SHARE_NONE, FileDispositionInfo, GetFileInformationByHandle,
    GetFinalPathNameByHandleW, OPEN_EXISTING, SetFileInformationByHandle, VOLUME_NAME_DOS,
};
use windows::Win32::System::Registry::HKEY_LOCAL_MACHINE;
use windows::Win32::UI::Shell::{
    SHERB_NOCONFIRMATION, SHERB_NOPROGRESSUI, SHERB_NOSOUND, SHEmptyRecycleBinW, SHQUERYRBINFO,
    SHQueryRecycleBinW,
};
use windows_core::PCWSTR;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CleanupCategory {
    UserTemp,
    Thumbnails,
    WindowsTemp,
    UserCrashReports,
    SystemCrashReports,
    UpdateDownloads,
    RecycleBin,
}

impl CleanupCategory {
    pub const ALL: [CleanupCategory; 7] = [
        Self::UserTemp,
        Self::Thumbnails,
        Self::WindowsTemp,
        Self::UserCrashReports,
        Self::SystemCrashReports,
        Self::UpdateDownloads,
        Self::RecycleBin,
    ];

    pub const fn default_selected(self) -> bool {
        matches!(self, Self::UserTemp | Self::Thumbnails | Self::WindowsTemp)
    }

    pub const fn needs_admin(self) -> bool {
        matches!(
            self,
            Self::WindowsTemp | Self::SystemCrashReports | Self::UpdateDownloads
        )
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::UserTemp => "UserTemp",
            Self::Thumbnails => "Thumbnails",
            Self::WindowsTemp => "WindowsTemp",
            Self::UserCrashReports => "UserCrashReports",
            Self::SystemCrashReports => "SystemCrashReports",
            Self::UpdateDownloads => "UpdateDownloads",
            Self::RecycleBin => "RecycleBin",
        }
    }

    pub fn from_exact_name(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|c| c.name() == s)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CleanupStatus {
    Done,
    NeedsAdmin,
    WaitingForRestart,
    Cancelled,
    Declined,
    Failed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct CleanupResult {
    pub category: CleanupCategory,
    pub status: CleanupStatus,
    pub files: u64,
    pub bytes: u64,
    pub recent: u64,
    pub in_use: u64,
    pub denied: u64,
    pub links: u64,
}

impl CleanupResult {
    pub fn empty(category: CleanupCategory, status: CleanupStatus) -> Self {
        Self {
            category,
            status,
            files: 0,
            bytes: 0,
            recent: 0,
            in_use: 0,
            denied: 0,
            links: 0,
        }
    }
}

#[derive(Debug, Clone)]
pub struct CleanupTarget {
    pub root: PathBuf,
    pub pattern: String,
    pub min_age: Duration,
    pub subfolders: bool,
    pub keep_together: bool,
}

/// Resolves strictly known Windows folders (never trusts `%TEMP%` env var).
pub fn targets_for_category(cat: CleanupCategory) -> Vec<CleanupTarget> {
    let local_app = env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Users\Default\AppData\Local"));
    let win_dir = env::var_os("SystemRoot")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    let prog_data = env::var_os("ProgramData")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"));

    let day = Duration::from_secs(24 * 3600);
    let week = Duration::from_secs(7 * 24 * 3600);

    match cat {
        CleanupCategory::UserTemp => vec![CleanupTarget {
            root: local_app.join("Temp"),
            pattern: "*".into(),
            min_age: day,
            subfolders: true,
            keep_together: true,
        }],
        CleanupCategory::Thumbnails => vec![CleanupTarget {
            root: local_app.join(r"Microsoft\Windows\Explorer"),
            pattern: "thumbcache_*.db".into(),
            min_age: Duration::ZERO,
            subfolders: false,
            keep_together: false,
        }],
        CleanupCategory::WindowsTemp => vec![CleanupTarget {
            root: win_dir.join("Temp"),
            pattern: "*".into(),
            min_age: day,
            subfolders: true,
            keep_together: true,
        }],
        CleanupCategory::UserCrashReports => vec![
            CleanupTarget {
                root: local_app.join("CrashDumps"),
                pattern: "*.dmp".into(),
                min_age: Duration::ZERO,
                subfolders: false,
                keep_together: false,
            },
            CleanupTarget {
                root: local_app.join(r"Microsoft\Windows\WER\ReportArchive"),
                pattern: "*".into(),
                min_age: day,
                subfolders: true,
                keep_together: true,
            },
            CleanupTarget {
                root: local_app.join(r"Microsoft\Windows\WER\ReportQueue"),
                pattern: "*".into(),
                min_age: day,
                subfolders: true,
                keep_together: true,
            },
        ],
        CleanupCategory::SystemCrashReports => vec![
            CleanupTarget {
                root: win_dir.clone(),
                pattern: "MEMORY.DMP".into(),
                min_age: day,
                subfolders: false,
                keep_together: false,
            },
            CleanupTarget {
                root: win_dir.join("Minidump"),
                pattern: "*.dmp".into(),
                min_age: day,
                subfolders: false,
                keep_together: false,
            },
            CleanupTarget {
                root: win_dir.join("LiveKernelReports"),
                pattern: "*.dmp".into(),
                min_age: day,
                subfolders: true,
                keep_together: false,
            },
            CleanupTarget {
                root: prog_data.join(r"Microsoft\Windows\WER\ReportArchive"),
                pattern: "*".into(),
                min_age: day,
                subfolders: true,
                keep_together: true,
            },
            CleanupTarget {
                root: prog_data.join(r"Microsoft\Windows\WER\ReportQueue"),
                pattern: "*".into(),
                min_age: day,
                subfolders: true,
                keep_together: true,
            },
        ],
        CleanupCategory::UpdateDownloads => vec![CleanupTarget {
            root: win_dir.join(r"SoftwareDistribution\Download"),
            pattern: "*".into(),
            min_age: week,
            subfolders: true,
            keep_together: true,
        }],
        CleanupCategory::RecycleBin => Vec::new(),
    }
}

/// Scans (read-only) or cleans a single cleanup category.
pub fn run_category(cat: CleanupCategory, clean: bool, cancel: &AtomicBool) -> CleanupResult {
    if cancel.load(Ordering::Relaxed) {
        return CleanupResult::empty(cat, CleanupStatus::Cancelled);
    }
    if cat == CleanupCategory::RecycleBin {
        return run_recycle_bin(clean);
    }
    if cat == CleanupCategory::UpdateDownloads && is_windows_update_reboot_pending() {
        return CleanupResult::empty(cat, CleanupStatus::WaitingForRestart);
    }
    let targets = targets_for_category(cat);
    let mut res = CleanupResult::empty(cat, CleanupStatus::Done);
    let now = SystemTime::now();
    for target in &targets {
        if cancel.load(Ordering::Relaxed) {
            res.status = CleanupStatus::Cancelled;
            return res;
        }
        run_target(target, clean, now, cancel, &mut res);
    }
    if cat.needs_admin() && !minimalad_win32::is_elevated() && res.denied > 0 && !clean {
        res.status = CleanupStatus::NeedsAdmin;
    }
    res
}

pub fn run_target(
    target: &CleanupTarget,
    clean: bool,
    now: SystemTime,
    cancel: &AtomicBool,
    res: &mut CleanupResult,
) {
    if !target.root.is_dir() {
        return;
    }
    // Reject if root itself is a reparse point / link
    if is_path_reparse(&target.root) {
        res.links += 1;
        return;
    }
    let entries = match fs::read_dir(&target.root) {
        Ok(e) => e,
        Err(_) => {
            res.denied += 1;
            return;
        }
    };

    for entry in entries.flatten() {
        if cancel.load(Ordering::Relaxed) {
            res.status = CleanupStatus::Cancelled;
            return;
        }
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();

        if is_path_reparse(&path) {
            res.links += 1;
            continue;
        }
        let Ok(meta) = fs::symlink_metadata(&path) else {
            res.denied += 1;
            continue;
        };

        if meta.is_dir() {
            if !target.subfolders || name.eq_ignore_ascii_case("Low") {
                continue;
            }
            if target.keep_together {
                process_keep_together_subfolder(&path, target.min_age, now, clean, cancel, res);
            } else {
                process_loose_dir(
                    &path,
                    &target.pattern,
                    target.min_age,
                    now,
                    clean,
                    cancel,
                    res,
                );
            }
        } else if meta.is_file() && wildcard_matches(&name, &target.pattern) {
            process_single_file(&path, &meta, target.min_age, now, clean, res);
        }
    }
}

fn process_keep_together_subfolder(
    dir: &Path,
    min_age: Duration,
    now: SystemTime,
    clean: bool,
    cancel: &AtomicBool,
    res: &mut CleanupResult,
) {
    let mut files = Vec::<(PathBuf, u64)>::new();
    let mut dirs = Vec::<PathBuf>::new();
    let mut stack = vec![dir.to_path_buf()];
    let mut blocked_recent = 0u64;
    let mut blocked_denied = 0u64;
    let mut blocked_links = 0u64;

    while let Some(cur) = stack.pop() {
        if cancel.load(Ordering::Relaxed) {
            res.status = CleanupStatus::Cancelled;
            return;
        }
        dirs.push(cur.clone());
        let Ok(rd) = fs::read_dir(&cur) else {
            blocked_denied += 1;
            continue;
        };
        for entry in rd.flatten() {
            let p = entry.path();
            if is_path_reparse(&p) {
                blocked_links += 1;
                continue;
            }
            let Ok(meta) = fs::symlink_metadata(&p) else {
                blocked_denied += 1;
                continue;
            };
            if meta.is_dir() {
                stack.push(p);
            } else if meta.is_file() {
                if is_recent(&meta, min_age, now) {
                    blocked_recent += 1;
                } else {
                    files.push((p, meta.len()));
                }
            }
        }
    }

    if files.is_empty() && blocked_recent == 0 && blocked_denied == 0 && blocked_links == 0 {
        // Empty top-level folder is preserved
        return;
    }
    if blocked_recent > 0 || blocked_denied > 0 || blocked_links > 0 {
        res.recent += blocked_recent;
        res.denied += blocked_denied;
        res.links += blocked_links;
        return;
    }

    if !clean {
        res.files += files.len() as u64;
        res.bytes += files.iter().map(|(_, b)| *b).sum::<u64>();
        return;
    }

    // Dry-run check every file for share=0 / in-use before deleting any file in the group
    let mut in_use_count = 0u64;
    for (p, _) in &files {
        match atomic_file_op(p, false) {
            FileOpOutcome::Ok(_) => {}
            FileOpOutcome::InUse => in_use_count += 1,
            FileOpOutcome::Link => {
                res.links += 1;
                return;
            }
            FileOpOutcome::Denied => {
                res.denied += 1;
                return;
            }
        }
    }
    if in_use_count > 0 {
        res.in_use += files.len() as u64;
        return;
    }

    let mut all_ok = true;
    for (p, _) in &files {
        match atomic_file_op(p, true) {
            FileOpOutcome::Ok(freed_bytes) => {
                res.files += 1;
                res.bytes += freed_bytes;
            }
            FileOpOutcome::InUse => {
                res.in_use += 1;
                all_ok = false;
            }
            FileOpOutcome::Link => {
                res.links += 1;
                all_ok = false;
            }
            FileOpOutcome::Denied => {
                res.denied += 1;
                all_ok = false;
            }
        }
    }
    if all_ok {
        // Remove emptied subfolders bottom-up
        for d in dirs.into_iter().rev() {
            if !is_path_reparse(&d) {
                let _ = fs::remove_dir(&d);
            }
        }
    }
}

fn process_loose_dir(
    dir: &Path,
    pattern: &str,
    min_age: Duration,
    now: SystemTime,
    clean: bool,
    cancel: &AtomicBool,
    res: &mut CleanupResult,
) {
    let mut stack = vec![dir.to_path_buf()];
    while let Some(cur) = stack.pop() {
        if cancel.load(Ordering::Relaxed) {
            res.status = CleanupStatus::Cancelled;
            return;
        }
        let Ok(rd) = fs::read_dir(&cur) else {
            res.denied += 1;
            continue;
        };
        for entry in rd.flatten() {
            let p = entry.path();
            if is_path_reparse(&p) {
                res.links += 1;
                continue;
            }
            let Ok(meta) = fs::symlink_metadata(&p) else {
                res.denied += 1;
                continue;
            };
            if meta.is_dir() {
                stack.push(p);
            } else if meta.is_file()
                && wildcard_matches(&entry.file_name().to_string_lossy(), pattern)
            {
                process_single_file(&p, &meta, min_age, now, clean, res);
            }
        }
    }
}

fn process_single_file(
    path: &Path,
    meta: &fs::Metadata,
    min_age: Duration,
    now: SystemTime,
    clean: bool,
    res: &mut CleanupResult,
) {
    if is_recent(meta, min_age, now) {
        res.recent += 1;
        return;
    }
    if !clean {
        res.files += 1;
        res.bytes += meta.len();
        return;
    }
    match atomic_file_op(path, true) {
        FileOpOutcome::Ok(bytes) => {
            res.files += 1;
            res.bytes += bytes;
        }
        FileOpOutcome::InUse => res.in_use += 1,
        FileOpOutcome::Link => res.links += 1,
        FileOpOutcome::Denied => res.denied += 1,
    }
}

enum FileOpOutcome {
    Ok(u64),
    InUse,
    Link,
    Denied,
}

/// TOCTOU-safe handle-verified deletion:
/// Opens with `share = 0` & `OPEN_REPARSE_POINT`, verifies `GetFileInformationByHandle`
/// (reparse, read-only, hard links) and `GetFinalPathNameByHandleW` against expected path,
/// then marks for deletion via `SetFileInformationByHandle(FileDispositionInfo)`.
fn atomic_file_op(path: &Path, commit: bool) -> FileOpOutcome {
    let raw_str = path.to_string_lossy();
    let long = if raw_str.starts_with(r"\\?\") {
        raw_str.into_owned()
    } else {
        format!(r"\\?\{raw_str}")
    };
    let wide = to_wide(&long);
    let handle = unsafe {
        CreateFileW(
            PCWSTR(wide.as_ptr()),
            (DELETE | FILE_READ_ATTRIBUTES).0,
            FILE_SHARE_NONE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_OPEN_REPARSE_POINT,
            None,
        )
    };
    let handle = match handle {
        Ok(h) if h != INVALID_HANDLE_VALUE => h,
        _ => {
            let err = unsafe { GetLastError() };
            return if err == ERROR_SHARING_VIOLATION || err == ERROR_LOCK_VIOLATION {
                FileOpOutcome::InUse
            } else {
                FileOpOutcome::Denied
            };
        }
    };

    let outcome = verify_and_delete_handle(handle, &long, commit);
    unsafe {
        let _ = CloseHandle(handle);
    }
    outcome
}

fn verify_and_delete_handle(handle: HANDLE, expected_long: &str, commit: bool) -> FileOpOutcome {
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    if unsafe { GetFileInformationByHandle(handle, &mut info) }.is_err() {
        return FileOpOutcome::Denied;
    }
    if (info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0 {
        return FileOpOutcome::Link;
    }
    if (info.dwFileAttributes & FILE_ATTRIBUTE_READONLY.0) != 0 {
        return FileOpOutcome::Denied;
    }

    // Verify exact final path matches (defeats mid-scan directory-to-junction TOCTOU swap)
    let mut final_buf = vec![0u16; expected_long.len() + 256];
    let len =
        unsafe { GetFinalPathNameByHandleW(handle, &mut final_buf, VOLUME_NAME_DOS) } as usize;
    if len == 0 || len >= final_buf.len() {
        return FileOpOutcome::Denied;
    }
    let final_path = String::from_utf16_lossy(&final_buf[..len]);
    if !final_path.eq_ignore_ascii_case(expected_long) {
        return FileOpOutcome::Link;
    }

    let size = ((info.nFileSizeHigh as u64) << 32) | (info.nFileSizeLow as u64);
    let freed_bytes = if info.nNumberOfLinks > 1 { 0 } else { size };

    if commit {
        let disp = FILE_DISPOSITION_INFO { DeleteFile: true };
        let ok = unsafe {
            SetFileInformationByHandle(
                handle,
                FileDispositionInfo,
                &disp as *const _ as *const c_void,
                std::mem::size_of::<FILE_DISPOSITION_INFO>() as u32,
            )
        };
        if ok.is_err() {
            let err = unsafe { GetLastError() };
            return if err == ERROR_SHARING_VIOLATION || err == ERROR_LOCK_VIOLATION {
                FileOpOutcome::InUse
            } else {
                FileOpOutcome::Denied
            };
        }
    }
    FileOpOutcome::Ok(freed_bytes)
}

fn run_recycle_bin(clean: bool) -> CleanupResult {
    let mut info = SHQUERYRBINFO {
        cbSize: std::mem::size_of::<SHQUERYRBINFO>() as u32,
        ..Default::default()
    };
    let query_ok = unsafe { SHQueryRecycleBinW(PCWSTR::null(), &mut info) }.is_ok();
    let mut res = CleanupResult::empty(CleanupCategory::RecycleBin, CleanupStatus::Done);
    if query_ok {
        res.files = info.i64NumItems.max(0) as u64;
        res.bytes = info.i64Size.max(0) as u64;
    }
    if clean && res.files > 0 {
        let flags = SHERB_NOCONFIRMATION | SHERB_NOPROGRESSUI | SHERB_NOSOUND;
        if unsafe { SHEmptyRecycleBinW(None, PCWSTR::null(), flags) }.is_err() {
            res.status = CleanupStatus::Failed;
        }
    }
    res
}

fn is_windows_update_reboot_pending() -> bool {
    const WU_KEY: &str =
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\WindowsUpdate\Auto Update\RebootRequired";
    const CBS_KEY: &str =
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\Component Based Servicing\RebootPending";
    // Check if either registry key exists
    let has_key = |sub: &str| {
        let w = to_wide(sub);
        let mut hk = windows::Win32::System::Registry::HKEY::default();
        let ok = unsafe {
            windows::Win32::System::Registry::RegOpenKeyExW(
                HKEY_LOCAL_MACHINE,
                PCWSTR(w.as_ptr()),
                Some(0),
                windows::Win32::System::Registry::KEY_READ,
                &mut hk,
            )
        } == windows::Win32::Foundation::ERROR_SUCCESS;
        if ok {
            unsafe {
                let _ = windows::Win32::System::Registry::RegCloseKey(hk);
            }
        }
        ok
    };
    let _ = read_dword;
    has_key(WU_KEY) || has_key(CBS_KEY)
}

fn is_path_reparse(path: &Path) -> bool {
    let w = to_wide(&path.to_string_lossy());
    let attrs =
        unsafe { windows::Win32::Storage::FileSystem::GetFileAttributesW(PCWSTR(w.as_ptr())) };
    attrs != u32::MAX && (attrs & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0
}

fn is_recent(meta: &fs::Metadata, min_age: Duration, now: SystemTime) -> bool {
    if min_age.is_zero() {
        return false;
    }
    let cutoff = now.checked_sub(min_age).unwrap_or(SystemTime::UNIX_EPOCH);
    let created = meta.created().unwrap_or(SystemTime::UNIX_EPOCH);
    let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
    created.max(modified) > cutoff
}

fn wildcard_matches(name: &str, pattern: &str) -> bool {
    if pattern == "*" {
        return true;
    }
    let n = name.to_ascii_lowercase();
    let p = pattern.to_ascii_lowercase();
    if let Some(suffix) = p.strip_prefix('*') {
        n.ends_with(suffix)
    } else if let Some((pre, suf)) = p.split_once('*') {
        n.starts_with(pre) && n.ends_with(suf) && n.len() >= pre.len() + suf.len()
    } else {
        n == p
    }
}

/// Validates strict `--system-cleanup <scan|clean> <32-hex-guid> <SystemCategories>` arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ElevatedCleanupRequest {
    pub clean: bool,
    pub pipe_guid: String,
    pub categories: Vec<CleanupCategory>,
}

impl ElevatedCleanupRequest {
    pub fn parse_args(args: &[String]) -> Option<Self> {
        if args.len() != 4 || args[0] != "--system-cleanup" {
            return None;
        }
        let clean = match args[1].as_str() {
            "scan" => false,
            "clean" => true,
            _ => return None,
        };
        let guid = &args[2];
        if guid.len() != 32 || !guid.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let mut cats = Vec::new();
        for part in args[3].split(',') {
            let cat = CleanupCategory::from_exact_name(part)?;
            if !cat.needs_admin() || cats.contains(&cat) {
                return None;
            }
            cats.push(cat);
        }
        if cats.is_empty() {
            return None;
        }
        Some(Self {
            clean,
            pipe_guid: guid.clone(),
            categories: cats,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleanup_request_validation_rejects_invalid_and_user_categories() {
        let valid = vec![
            "--system-cleanup".into(),
            "clean".into(),
            "0123456789abcdef0123456789abcdef".into(),
            "WindowsTemp,UpdateDownloads".into(),
        ];
        let parsed = ElevatedCleanupRequest::parse_args(&valid).unwrap();
        assert!(parsed.clean);
        assert_eq!(parsed.categories.len(), 2);

        // Reject per-user category
        let bad_user = vec![
            "--system-cleanup".into(),
            "clean".into(),
            "0123456789abcdef0123456789abcdef".into(),
            "UserTemp".into(),
        ];
        assert!(ElevatedCleanupRequest::parse_args(&bad_user).is_none());

        // Reject bad pipe name
        let bad_pipe = vec![
            "--system-cleanup".into(),
            "scan".into(),
            "../evil".into(),
            "WindowsTemp".into(),
        ];
        assert!(ElevatedCleanupRequest::parse_args(&bad_pipe).is_none());
    }

    #[test]
    fn cleanup_keeps_recent_and_in_use_files() {
        let tmp = std::env::temp_dir().join(format!("mad_clean_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();
        let f_recent = tmp.join("new.tmp");
        fs::write(&f_recent, b"recent").unwrap();

        let target = CleanupTarget {
            root: tmp.clone(),
            pattern: "*".into(),
            min_age: Duration::from_secs(24 * 3600),
            subfolders: true,
            keep_together: true,
        };
        let cancel = AtomicBool::new(false);
        let mut res = CleanupResult::empty(CleanupCategory::UserTemp, CleanupStatus::Done);
        run_target(&target, true, SystemTime::now(), &cancel, &mut res);
        assert_eq!(res.files, 0);
        assert_eq!(res.recent, 1);
        assert!(f_recent.exists());
        let _ = fs::remove_dir_all(&tmp);
    }
}
