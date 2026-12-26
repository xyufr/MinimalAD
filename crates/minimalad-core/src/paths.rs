use std::env;
use std::path::{Path, PathBuf};

/// Standard filesystem locations for MinimalAD (compatible with C# MinimalAD v1.x).
#[derive(Debug, Clone)]
pub struct MinimalAdPaths {
    pub data_root: PathBuf,
    pub user_config_root: PathBuf,
    pub install_dir: PathBuf,
    pub portable: bool,
}

impl MinimalAdPaths {
    pub const DEFAULT_INSTALL_DIR: &'static str = r"C:\Program Files\MinimalAD";

    /// Resolve standard installed paths:
    /// - Data root: `C:\ProgramData\MinimalAD`
    /// - User config: `%LOCALAPPDATA%\MinimalAD`
    /// - Install dir: `C:\Program Files\MinimalAD`
    pub fn standard() -> Self {
        let program_data = env::var_os("ProgramData")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"));
        let local_app_data = env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| program_data.clone());
        Self {
            data_root: program_data.join("MinimalAD"),
            user_config_root: local_app_data.join("MinimalAD"),
            install_dir: PathBuf::from(Self::DEFAULT_INSTALL_DIR),
            portable: false,
        }
    }

    /// Resolve portable paths anchored alongside the executable or a specified root.
    pub fn portable(base_dir: impl AsRef<Path>) -> Self {
        let base = base_dir.as_ref().to_path_buf();
        let data = base.join("data");
        Self {
            data_root: data.clone(),
            user_config_root: data.join("user"),
            install_dir: base,
            portable: true,
        }
    }

    /// Construct custom paths (primarily for unit tests and benchmarks).
    pub fn custom(data_root: impl AsRef<Path>) -> Self {
        let root = data_root.as_ref().to_path_buf();
        Self {
            data_root: root.clone(),
            user_config_root: root.join("user"),
            install_dir: root.join("install"),
            portable: true,
        }
    }

    pub fn config_file(&self) -> PathBuf {
        self.data_root.join("config.json")
    }

    pub fn user_prefs_file(&self) -> PathBuf {
        self.user_config_root.join("preferences.json")
    }

    pub fn signatures_dir(&self) -> PathBuf {
        self.data_root.join("signatures")
    }

    pub fn quarantine_dir(&self) -> PathBuf {
        self.data_root.join("quarantine")
    }

    pub fn scan_cache_file(&self) -> PathBuf {
        self.data_root.join("scan-cache.json")
    }

    pub fn logs_dir(&self) -> PathBuf {
        self.data_root.join("logs")
    }

    pub fn defender_spikes_log(&self) -> PathBuf {
        self.logs_dir().join("defender-spikes.jsonl")
    }

    pub fn ensure_dirs(&self) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.data_root)?;
        std::fs::create_dir_all(&self.user_config_root)?;
        std::fs::create_dir_all(self.signatures_dir())?;
        std::fs::create_dir_all(self.quarantine_dir())?;
        std::fs::create_dir_all(self.logs_dir())?;
        Ok(())
    }

    /// Returns the interactive user's profile directory.
    pub fn user_profile() -> PathBuf {
        if let Some(profile) = env::var_os("USERPROFILE") {
            let p = PathBuf::from(profile);
            let lower = p.to_string_lossy().to_ascii_lowercase();
            if !lower.contains(r"\system32\config\systemprofile") {
                return p;
            }
        }
        // Fallback when running under LocalSystem: find most recent real user profile
        let sys_drive = env::var("SystemDrive").unwrap_or_else(|_| "C:".to_string());
        let users_dir = PathBuf::from(format!(r"{sys_drive}\Users"));
        let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
        if let Ok(entries) = std::fs::read_dir(&users_dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if !path.is_dir() {
                    continue;
                }
                let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
                if matches!(
                    name.as_str(),
                    "public" | "default" | "default user" | "all users" | "desktop.ini"
                ) {
                    continue;
                }
                if !path.join("Downloads").is_dir() && !path.join("Desktop").is_dir() {
                    continue;
                }
                if let Ok(meta) = entry.metadata()
                    && let Ok(modified) = meta.modified()
                    && best.as_ref().is_none_or(|(t, _)| modified > *t)
                {
                    best = Some((modified, path));
                }
            }
        }
        best.map(|(_, p)| p)
            .unwrap_or_else(|| PathBuf::from(r"C:\Users\Public"))
    }
}
