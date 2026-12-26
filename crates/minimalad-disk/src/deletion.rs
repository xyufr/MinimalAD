use crate::reader::to_long_path;
use minimalad_win32::to_wide;
use std::env;
use std::fs;
use std::path::Path;
use windows::Win32::Foundation::HWND;
use windows::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_READONLY, FILE_ATTRIBUTE_REPARSE_POINT, GetFileAttributesW, SetFileAttributesW,
};
use windows::Win32::UI::Shell::{
    FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_WANTNUKEWARNING, SHFILEOPSTRUCTW,
    SHFileOperationW,
};
use windows_core::PCWSTR;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeleteOutcome {
    Deleted,
    Protected,
    PathTooLong,
    Cancelled,
    Failed(String),
}

/// Safe deletion rules matching C# `DiskDeletion` 100% — blocks Windows system directories,
/// Program Files, user profile roots, and never traverses symlinks/junctions.
pub struct DiskDeletion;

impl DiskDeletion {
    pub fn is_protected(path: &str) -> bool {
        let norm = normalize_win_path(path);
        if norm.is_empty() {
            return true;
        }
        // Drive root (e.g., "c:" or "c:\")
        if norm.len() <= 3 && norm.as_bytes().get(1) == Some(&b':') {
            return true;
        }

        // Protected drive-root names & anything inside them
        const ROOT_PROTECTED: [&str; 5] = [
            "$recycle.bin",
            "system volume information",
            "pagefile.sys",
            "hiberfil.sys",
            "swapfile.sys",
        ];
        if norm.len() > 3 && norm.as_bytes()[1] == b':' {
            let after_drive = norm[3..].trim_start_matches('\\');
            let first_seg = after_drive.split('\\').next().unwrap_or("");
            if ROOT_PROTECTED.contains(&first_seg) {
                return true;
            }
        }

        let sys_drive = env::var("SystemDrive")
            .unwrap_or_else(|_| "C:".to_string())
            .to_ascii_lowercase();
        let sys_root = normalize_win_path(
            &env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string()),
        );
        let pf = normalize_win_path(
            &env::var("ProgramFiles").unwrap_or_else(|_| r"C:\Program Files".to_string()),
        );
        let pf86 = normalize_win_path(
            &env::var("ProgramFiles(x86)")
                .unwrap_or_else(|_| r"C:\Program Files (x86)".to_string()),
        );
        let prog_data = normalize_win_path(
            &env::var("ProgramData").unwrap_or_else(|_| r"C:\ProgramData".to_string()),
        );
        let user_prof = normalize_win_path(&env::var("USERPROFILE").unwrap_or_default());

        // Protected trees (cannot delete the folder, anything inside it, or any ancestor)
        let protected_trees = [
            sys_root,
            format!(r"{pf}\windowsapps"),
            format!(r"{sys_drive}\boot"),
            format!(r"{sys_drive}\efi"),
            format!(r"{sys_drive}\recovery"),
            format!(r"{sys_drive}\bootmgr"),
            format!(r"{sys_drive}\bootnxt"),
        ];
        for tree in &protected_trees {
            if !tree.is_empty()
                && (is_same_or_inside(&norm, tree) || is_same_or_inside(tree, &norm))
            {
                return true;
            }
        }

        // Protected folders (folder itself and ancestors protected; items inside allowed)
        let mut protected_folders = vec![pf, pf86, prog_data, format!(r"{sys_drive}\users")];
        if !user_prof.is_empty() {
            protected_folders.push(user_prof.clone());
            protected_folders.push(format!(r"{user_prof}\appdata"));
            protected_folders.push(format!(r"{user_prof}\appdata\roaming"));
            protected_folders.push(format!(r"{user_prof}\appdata\local"));
            protected_folders.push(format!(r"{user_prof}\appdata\locallow"));
        }
        for folder in &protected_folders {
            if !folder.is_empty() && is_same_or_inside(folder, &norm) {
                return true;
            }
        }
        false
    }

    /// Sends `path` to Windows Recycle Bin via `SHFileOperationW` (prompting if too large).
    pub fn recycle(path: &str, owner: HWND) -> DeleteOutcome {
        if Self::is_protected(path) {
            return DeleteOutcome::Protected;
        }
        if path.len() > 259 {
            return DeleteOutcome::PathTooLong;
        }
        if !Path::new(path).exists() {
            return DeleteOutcome::Deleted;
        }
        // Double-NUL terminated list required by SHFileOperationW
        let mut from: Vec<u16> = path.encode_utf16().collect();
        from.push(0);
        from.push(0);

        let mut op = SHFILEOPSTRUCTW {
            hwnd: owner,
            wFunc: FO_DELETE,
            pFrom: PCWSTR(from.as_ptr()),
            pTo: PCWSTR::null(),
            fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_WANTNUKEWARNING).0 as u16,
            fAnyOperationsAborted: false.into(),
            hNameMappings: std::ptr::null_mut(),
            lpszProgressTitle: PCWSTR::null(),
        };
        let code = unsafe { SHFileOperationW(&mut op) };
        if op.fAnyOperationsAborted.as_bool() || code == 0x75 || code == 1223 {
            DeleteOutcome::Cancelled
        } else if code == 0 {
            DeleteOutcome::Deleted
        } else {
            DeleteOutcome::Failed(format!("SHFileOperationW error 0x{code:X}"))
        }
    }

    /// Permanently deletes a file, directory, or link without ever traversing link targets.
    pub fn delete_permanently(path: &str) -> DeleteOutcome {
        if Self::is_protected(path) {
            return DeleteOutcome::Protected;
        }
        let long = to_long_path(path);
        let p = Path::new(&long);
        let meta = match fs::symlink_metadata(p) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return DeleteOutcome::Deleted,
            Err(e) => return DeleteOutcome::Failed(e.to_string()),
        };

        clear_readonly(&long);
        let is_link = is_reparse_point(&long);
        if is_link {
            let res = if meta.is_dir() {
                fs::remove_dir(p)
            } else {
                fs::remove_file(p)
            };
            return match res {
                Ok(()) => DeleteOutcome::Deleted,
                Err(e) => DeleteOutcome::Failed(clean_err(e)),
            };
        }

        if meta.is_file() {
            return match fs::remove_file(p) {
                Ok(()) => DeleteOutcome::Deleted,
                Err(e) => DeleteOutcome::Failed(clean_err(e)),
            };
        }

        let mut first_err: Option<String> = None;
        delete_dir_best_effort(p, &mut first_err);
        match first_err {
            None => DeleteOutcome::Deleted,
            Some(msg) => DeleteOutcome::Failed(msg),
        }
    }
}

fn delete_dir_best_effort(dir: &Path, first_err: &mut Option<String>) {
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let child = entry.path();
            let child_str = child.to_string_lossy().into_owned();
            clear_readonly(&child_str);
            let is_link = is_reparse_point(&child_str);
            if let Ok(meta) = fs::symlink_metadata(&child) {
                if is_link {
                    let res = if meta.is_dir() {
                        fs::remove_dir(&child)
                    } else {
                        fs::remove_file(&child)
                    };
                    if let Err(e) = res
                        && first_err.is_none()
                    {
                        *first_err = Some(format!(
                            "{}: {}",
                            entry.file_name().to_string_lossy(),
                            clean_err(e)
                        ));
                    }
                } else if meta.is_dir() {
                    delete_dir_best_effort(&child, first_err);
                } else if let Err(e) = fs::remove_file(&child)
                    && first_err.is_none()
                {
                    *first_err = Some(format!(
                        "{}: {}",
                        entry.file_name().to_string_lossy(),
                        clean_err(e)
                    ));
                }
            }
        }
    }
    if let Err(e) = fs::remove_dir(dir)
        && first_err.is_none()
    {
        *first_err = Some(clean_err(e));
    }
}

fn clear_readonly(long_path: &str) {
    let w = to_wide(long_path);
    let attrs = unsafe { GetFileAttributesW(PCWSTR(w.as_ptr())) };
    if attrs != u32::MAX && (attrs & FILE_ATTRIBUTE_READONLY.0) != 0 {
        unsafe {
            let _ = SetFileAttributesW(
                PCWSTR(w.as_ptr()),
                windows::Win32::Storage::FileSystem::FILE_FLAGS_AND_ATTRIBUTES(
                    attrs & !FILE_ATTRIBUTE_READONLY.0,
                ),
            );
        }
    }
}

fn is_reparse_point(long_path: &str) -> bool {
    let w = to_wide(long_path);
    let attrs = unsafe { GetFileAttributesW(PCWSTR(w.as_ptr())) };
    attrs != u32::MAX && (attrs & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0
}

fn clean_err(e: std::io::Error) -> String {
    e.to_string().replace(r"\\?\", "")
}

fn normalize_win_path(p: &str) -> String {
    p.trim()
        .trim_start_matches(r"\\?\")
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_ascii_lowercase()
}

fn is_same_or_inside(path: &str, ancestor: &str) -> bool {
    if path == ancestor {
        return true;
    }
    path.starts_with(ancestor) && path.as_bytes().get(ancestor.len()) == Some(&b'\\')
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scanner::{DiskUsageScanner, ScanControl};
    use crate::treemap::{TreemapRect, compute_treemap};
    use std::sync::Arc;

    #[test]
    fn protected_paths_and_safe_deletion_work() {
        assert!(DiskDeletion::is_protected(r"C:\"));
        assert!(DiskDeletion::is_protected(r"C:\Windows"));
        assert!(DiskDeletion::is_protected(r"C:\Windows\System32\cmd.exe"));
        assert!(DiskDeletion::is_protected(r"C:\Program Files"));
        assert!(DiskDeletion::is_protected(r"C:\$Recycle.Bin\foo"));
        assert!(DiskDeletion::is_protected(r"C:\pagefile.sys"));
        assert!(!DiskDeletion::is_protected(r"C:\Windows.old"));
        assert!(!DiskDeletion::is_protected(r"D:\Backup\archive.zip"));
        assert_eq!(
            DiskDeletion::delete_permanently(r"C:\Windows\notepad.exe"),
            DeleteOutcome::Protected
        );
    }

    #[test]
    fn scanner_aggregates_and_computes_treemap() {
        let tmp = std::env::temp_dir().join(format!("mad_disk_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(tmp.join("videos")).unwrap();
        fs::create_dir_all(tmp.join("docs")).unwrap();
        fs::write(tmp.join("videos\\clip.mp4"), vec![0u8; 32 * 1024]).unwrap();
        fs::write(tmp.join("docs\\notes.txt"), vec![1u8; 8 * 1024]).unwrap();

        let tree = DiskUsageScanner::scan::<fn(crate::DiskScanProgress)>(
            &tmp.to_string_lossy(),
            Arc::new(ScanControl::default()),
            None,
        );
        assert!(!tree.was_cancelled);
        assert_eq!(tree.nodes[0].files, 2);
        assert!(tree.nodes[0].size >= 40 * 1024);

        let types = tree.file_types(0);
        assert!(types.iter().any(|t| t.extension == ".mp4"));
        assert!(types.iter().any(|t| t.extension == ".txt"));

        let large = tree.largest_files(0, 10, None, None);
        assert_eq!(large.len(), 2);

        let tiles = compute_treemap(
            &tree,
            0,
            TreemapRect {
                x: 0.0,
                y: 0.0,
                w: 600.0,
                h: 400.0,
            },
            32,
        );
        assert_eq!(tiles.len(), 2);

        let _ = fs::remove_dir_all(&tmp);
    }
}
