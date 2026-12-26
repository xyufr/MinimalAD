//! Where MinimalAD keeps its files.

use std::path::{Path, PathBuf};

/// Redirects the machine-wide data folder. Used by tests, benchmarks and portable mode, so that they never
/// touch the settings of an installed copy.
pub const DATA_DIR_VARIABLE: &str = "MINIMALAD_DATA_DIR";

/// `C:\ProgramData\MinimalAD`, or the redirected folder.
pub fn data_root() -> PathBuf {
    if let Some(dir) = std::env::var_os(DATA_DIR_VARIABLE).filter(|v| !v.is_empty()) {
        return PathBuf::from(dir);
    }
    std::env::var_os("ProgramData")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"))
        .join("MinimalAD")
}

/// True when the data folder was redirected, so this process must stay apart from the installed copy.
pub fn is_redirected() -> bool {
    std::env::var_os(DATA_DIR_VARIABLE).is_some_and(|v| !v.is_empty())
}

/// `%LOCALAPPDATA%\MinimalAD`, or `user` inside the redirected folder.
pub fn user_root() -> PathBuf {
    if is_redirected() {
        return data_root().join("user");
    }
    std::env::var_os("LOCALAPPDATA")
        .filter(|v| !v.is_empty())
        .map(|v| PathBuf::from(v).join("MinimalAD"))
        .unwrap_or_else(|| data_root().join("user"))
}

pub fn config_file(root: &Path) -> PathBuf {
    root.join("config.json")
}
pub fn signatures_dir(root: &Path) -> PathBuf {
    root.join("signatures")
}
pub fn quarantine_dir(root: &Path) -> PathBuf {
    root.join("quarantine")
}
pub fn scan_cache_file(root: &Path) -> PathBuf {
    root.join("scan-cache.json")
}
pub fn logs_dir(root: &Path) -> PathBuf {
    root.join("logs")
}

/// Default program folder, `C:\Program Files\MinimalAD`.
pub fn program_dir() -> PathBuf {
    std::env::var_os("ProgramFiles")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Program Files"))
        .join("MinimalAD")
}

/// Writes through a temporary file next to the target, so a crash never leaves half a file.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".tmp");
    let temporary = path.with_file_name(name);
    std::fs::write(&temporary, bytes)?;
    std::fs::rename(&temporary, path)
}
