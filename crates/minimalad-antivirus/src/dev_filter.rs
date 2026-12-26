use minimalad_core::config::{DevOptimizationPolicy, MinimalAdConfig};
use minimalad_core::paths::MinimalAdPaths;
use std::path::{Path, PathBuf};

pub struct DevEnvironmentDetector;

impl DevEnvironmentDetector {
    /// Discovers installed Visual Studio roots via `vswhere.exe` or standard paths.
    pub fn discover_visual_studio_paths() -> Vec<String> {
        let mut results = Vec::new();
        let vswhere =
            PathBuf::from(r"C:\Program Files (x86)\Microsoft Visual Studio\Installer\vswhere.exe");
        if vswhere.is_file()
            && let Ok(out) = std::process::Command::new(&vswhere)
                .args(["-all", "-products", "*", "-property", "installationPath"])
                .output()
            && out.status.success()
        {
            for line in String::from_utf8_lossy(&out.stdout).lines() {
                let trimmed = line.trim();
                if !trimmed.is_empty() && Path::new(trimmed).is_dir() {
                    results.push(trimmed.to_string());
                }
            }
        }
        results.sort();
        results.dedup();
        results
    }

    /// Rewrites LocalSystem `systemprofile` entries in config to the interactive user's profile.
    pub fn repair_config_paths_for_interactive_user(config: &mut MinimalAdConfig) {
        let profile = MinimalAdPaths::user_profile()
            .to_string_lossy()
            .into_owned();
        let fix = |list: &mut Vec<String>| {
            for item in list.iter_mut() {
                let lower = item.to_ascii_lowercase();
                if let Some(idx) = lower.find(r"\system32\config\systemprofile") {
                    let tail = &item[idx + r"\system32\config\systemprofile".len()..];
                    *item = format!("{profile}{tail}");
                }
            }
            list.dedup();
        };
        fix(&mut config.monitored_directories);
        fix(&mut config.trusted_dev_directories);
        for vs in Self::discover_visual_studio_paths() {
            if !config
                .trusted_dev_directories
                .iter()
                .any(|d| d.eq_ignore_ascii_case(&vs))
            {
                config.trusted_dev_directories.push(vs);
            }
        }
    }
}

pub struct DevEnvironmentFilter;

impl DevEnvironmentFilter {
    /// Evaluates whether `file_path` should be skipped based on trusted developer directories
    /// and build-artifact rules. Returns `Some(reason)` if skipped.
    pub fn evaluate(
        file_path: &str,
        config: &MinimalAdConfig,
        data_root: &Path,
        is_real_time_scan: bool,
    ) -> Option<&'static str> {
        if file_path.trim().is_empty() {
            return Some("Empty path");
        }
        let norm_file = normalize_path_lower(file_path);
        let norm_data = normalize_path_lower(&data_root.to_string_lossy());
        if !norm_data.is_empty() && is_under_dir(&norm_file, &norm_data) {
            return Some("MinimalAD internal data directory");
        }
        if config.dev_policy == DevOptimizationPolicy::Disabled {
            return None;
        }
        let in_trusted = config.trusted_dev_directories.iter().any(|dir| {
            let nd = normalize_path_lower(dir);
            !nd.is_empty() && is_under_dir(&norm_file, &nd)
        });
        if !in_trusted {
            return None;
        }
        if config.dev_policy == DevOptimizationPolicy::SkipAllRealTimeInTrustedDirs
            && is_real_time_scan
        {
            return Some("Trusted dev directory (SkipAllRealTimeInTrustedDirs)");
        }
        if config.dev_policy == DevOptimizationPolicy::SkipBuildArtifacts {
            // Check parent folder segments
            if let Some(parent) = Path::new(&norm_file).parent() {
                for comp in parent.components() {
                    let seg = comp.as_os_str().to_string_lossy();
                    if config
                        .build_artifact_folder_names
                        .iter()
                        .any(|n| seg.eq_ignore_ascii_case(n))
                    {
                        return Some("Developer build artifact folder");
                    }
                }
            }
            // Check compound or simple extensions
            if let Some(fname) = Path::new(&norm_file).file_name().and_then(|n| n.to_str())
                && config
                    .build_artifact_extensions
                    .iter()
                    .any(|ext| fname.ends_with(&ext.to_ascii_lowercase()))
            {
                return Some("Developer build artifact extension");
            }
        }
        None
    }
}

fn normalize_path_lower(p: &str) -> String {
    p.trim()
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_ascii_lowercase()
}

fn is_under_dir(file_lower: &str, dir_lower: &str) -> bool {
    if file_lower == dir_lower {
        return true;
    }
    file_lower.starts_with(dir_lower)
        && file_lower
            .as_bytes()
            .get(dir_lower.len())
            .is_some_and(|&b| b == b'\\')
}
