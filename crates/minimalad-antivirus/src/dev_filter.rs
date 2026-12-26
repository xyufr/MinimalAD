//! Leaves the build output of trusted developer folders alone, so that Visual Studio and MSBuild are not slowed down.

use std::path::Path;

use minimalad_core::config::{DevOptimizationPolicy, MinimalAdConfig};
use minimalad_core::text::{contains_ignore_case, eq_ignore_case};

pub const ENGINE_NAME: &str = "DevOptimizationFilter";

/// Why a file is not scanned, or `None` when it must be. `path` must be a full path.
/// `data_root` is MinimalAD's own folder with the quarantine vault, which is never scanned.
pub fn skip_reason(path: &Path, config: &MinimalAdConfig, data_root: &Path, real_time: bool) -> Option<String> {
    let text = path.to_string_lossy();
    if text.trim().is_empty() {
        return Some("Empty path".into());
    }
    if is_under(&text, &data_root.to_string_lossy()) {
        return Some("MinimalAD internal data directory".into());
    }
    if config.dev_policy == DevOptimizationPolicy::Disabled
        || !config.trusted_dev_directories.iter().any(|dir| is_under(&text, dir))
    {
        return None;
    }
    match config.dev_policy {
        DevOptimizationPolicy::SkipAllRealTimeInTrustedDirs => {
            real_time.then(|| "Trusted developer directory (real-time exclusion)".into())
        }
        DevOptimizationPolicy::SkipBuildArtifacts => {
            let (folders, name) = text.rsplit_once(['\\', '/']).unwrap_or(("", &text));
            if let Some(folder) = folders
                .split(['\\', '/'])
                .find(|f| !f.is_empty() && contains_ignore_case(&config.build_artifact_folder_names, f))
            {
                return Some(format!("Trusted dev build folder '{folder}'"));
            }
            config
                .build_artifact_extensions
                .iter()
                .find(|e| !e.is_empty() && ends_with_ignore_case(name, e))
                .map(|e| format!("Trusted dev build artifact '{e}'"))
        }
        DevOptimizationPolicy::Disabled => None,
    }
}

fn ends_with_ignore_case(text: &str, end: &str) -> bool {
    text.len().checked_sub(end.len()).and_then(|at| text.get(at..)).is_some_and(|tail| eq_ignore_case(tail, end))
}

/// `path` is `root` or something below it.
pub fn is_under(path: &str, root: &str) -> bool {
    if root.trim().is_empty() {
        return false;
    }
    let full = std::path::absolute(root).map(|p| p.to_string_lossy().into_owned());
    let root = full.as_deref().unwrap_or(root).trim_end_matches(['\\', '/']);
    match (path.get(..root.len()), path.get(root.len()..)) {
        (Some(start), Some(rest)) => (rest.is_empty() || rest.starts_with(['\\', '/'])) && eq_ignore_case(start, root),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skips_build_output_in_trusted_folders_only() {
        let mut config = MinimalAdConfig {
            trusted_dev_directories: vec![r"D:\Repos\".into()],
            dev_policy: DevOptimizationPolicy::SkipBuildArtifacts,
            ..MinimalAdConfig::default()
        };
        let skips = |config: &MinimalAdConfig, path: &str, real_time| {
            skip_reason(Path::new(path), config, Path::new(r"C:\Data"), real_time).is_some()
        };
        assert!(skips(&config, r"D:\Repos\MyApp\obj\Debug\net8.0\MyApp.pdb", true));
        assert!(skips(&config, r"D:\repos\MyApp\BIN\Release\MyApp.dll", true));
        assert!(skips(&config, r"D:\Repos\MyApp\View.g.cs", true));
        assert!(!skips(&config, r"D:\Repos\MyApp\Program.cs", true));
        // The name of the file itself is not a folder.
        assert!(!skips(&config, r"D:\Repos\MyApp\bin", true));
        assert!(!skips(&config, r"D:\Repos2\MyApp\bin\a.dll", true));
        assert!(!skips(&config, r"D:\Downloads\installer.exe", true));
        assert!(skips(&config, r"C:\Data\quarantine\x.madq", false));

        config.dev_policy = DevOptimizationPolicy::SkipAllRealTimeInTrustedDirs;
        assert!(skips(&config, r"D:\Repos\MyApp\Program.cs", true));
        assert!(!skips(&config, r"D:\Repos\MyApp\Program.cs", false));

        config.dev_policy = DevOptimizationPolicy::Disabled;
        assert!(!skips(&config, r"D:\Repos\MyApp\bin\a.dll", true));
        assert!(skips(&config, r"c:\data", true));
    }
}
