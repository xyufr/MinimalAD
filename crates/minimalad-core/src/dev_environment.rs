//! Finds Visual Studio, .NET and the folders of the signed-in user, and repairs paths that an old service
//! running as LocalSystem wrote to the config.

use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::config::MinimalAdConfig;
use crate::text::{add_unique, contains_ignore_case, eq_ignore_case, find_ignore_case};

const SYSTEM_PROFILE_MARKER: &str = r"\system32\config\systemprofile";
const VS_64: &str = r"C:\Program Files\Microsoft Visual Studio";
const VS_32: &str = r"C:\Program Files (x86)\Microsoft Visual Studio";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub fn is_system_profile_path(path: &str) -> bool {
    find_ignore_case(path, SYSTEM_PROFILE_MARKER).is_some()
}

fn text(path: PathBuf) -> String {
    path.to_string_lossy().trim().trim_end_matches(['\\', '/']).to_owned()
}

fn is_dir(path: &str) -> bool {
    Path::new(path).is_dir()
}

fn starts_with_ignore_case(text: &str, prefix: &str) -> bool {
    text.get(..prefix.len()).is_some_and(|start| eq_ignore_case(start, prefix))
}

/// Installation folders of every Visual Studio and Build Tools, on any drive.
pub fn visual_studio_paths() -> Vec<String> {
    let mut found = Vec::new();
    from_vswhere(&mut found);
    from_instances(&mut found);
    for fallback in [VS_64, VS_32] {
        if is_dir(fallback) && !found.iter().any(|p| starts_with_ignore_case(p, fallback)) {
            // Often only the installer lives here while Visual Studio itself is on another drive.
            let has_ide = ["2017", "2019", "2022", "2026"].iter().any(|y| Path::new(fallback).join(y).is_dir());
            if has_ide || found.is_empty() {
                add_unique(&mut found, fallback);
            }
        }
    }
    found.sort_by_key(|p| p.to_lowercase());
    found
}

fn from_vswhere(found: &mut Vec<String>) {
    let Some(root) = std::env::var_os("ProgramFiles(x86)") else { return };
    let vswhere = PathBuf::from(root).join(r"Microsoft Visual Studio\Installer\vswhere.exe");
    if !vswhere.is_file() {
        return;
    }
    let output = Command::new(vswhere)
        .args(["-all", "-products", "*", "-property", "installationPath", "-utf8"])
        .stdin(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .output();
    let Ok(output) = output else { return };
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        let path = line.trim().trim_end_matches(['\\', '/']);
        if is_dir(path) {
            add_unique(found, path);
        }
    }
}

fn from_instances(found: &mut Vec<String>) {
    let Some(root) = std::env::var_os("ProgramData") else { return };
    let instances = PathBuf::from(root).join(r"Microsoft\VisualStudio\Packages\_Instances");
    let Ok(entries) = std::fs::read_dir(instances) else { return };
    for entry in entries.flatten() {
        let Ok(json) = std::fs::read_to_string(entry.path().join("state.json")) else { continue };
        let Ok(state) = serde_json::from_str::<serde_json::Value>(&json) else { continue };
        if let Some(path) = state.get("installationPath").and_then(|v| v.as_str()) {
            let path = path.trim().trim_end_matches(['\\', '/']);
            if is_dir(path) {
                add_unique(found, path);
            }
        }
    }
}

pub fn dotnet_paths() -> Vec<String> {
    let mut found = Vec::new();
    if let Some(root) = std::env::var_os("DOTNET_ROOT").map(PathBuf::from).filter(|p| p.is_dir()) {
        add_unique(&mut found, &text(root));
    }
    if is_dir(r"C:\Program Files\dotnet") {
        add_unique(&mut found, r"C:\Program Files\dotnet");
    }
    found
}

/// The profile of the person using the PC, also when called from the service.
pub fn interactive_user_profile() -> Option<PathBuf> {
    if let Some(profile) = std::env::var_os("USERPROFILE").map(PathBuf::from)
        && !is_system_profile_path(&profile.to_string_lossy())
        && !profile.as_os_str().is_empty()
    {
        return Some(profile);
    }
    let system = std::env::var_os("SystemDrive").unwrap_or_else(|| "C:".into());
    let users = PathBuf::from(format!(r"{}\Users", system.to_string_lossy()));
    let mut profiles: Vec<_> = std::fs::read_dir(users)
        .ok()?
        .flatten()
        .filter(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            !["Public", "Default", "Default User", "All Users"].iter().any(|n| eq_ignore_case(n, &name))
        })
        .map(|e| e.path())
        .filter(|p| p.join("Downloads").is_dir() || p.join("Desktop").is_dir())
        .collect();
    profiles.sort_by_key(|p| std::fs::metadata(p).and_then(|m| m.modified()).ok());
    profiles.pop()
}

pub(crate) fn add_default_directories(config: &mut MinimalAdConfig) {
    if let Some(profile) = interactive_user_profile() {
        for (monitored, path) in user_directories(&profile) {
            let list =
                if monitored { &mut config.monitored_directories } else { &mut config.trusted_dev_directories };
            add_unique(list, &path);
        }
    }
    for path in dotnet_paths().into_iter().chain(visual_studio_paths()) {
        add_unique(&mut config.trusted_dev_directories, &path);
    }
}

/// `(is monitored, folder)`: entry points for downloads, and developer folders that are trusted.
fn user_directories(profile: &Path) -> [(bool, String); 6] {
    [
        (true, text(profile.join("Downloads"))),
        (true, text(profile.join("Desktop"))),
        (false, text(profile.join(r".nuget\packages"))),
        (false, text(profile.join(r"source\repos"))),
        (false, text(profile.join(r"AppData\Local\Microsoft\VisualStudio"))),
        (false, text(profile.join(r"AppData\Local\NuGet"))),
    ]
}

/// Replaces paths of the LocalSystem profile and adds missing real ones. Returns true when the config changed.
pub fn repair_config_paths(config: &mut MinimalAdConfig) -> bool {
    let mut changed = false;
    if let Some(profile) = interactive_user_profile() {
        let profile_text = text(profile.clone());
        changed |= replace_system_profile(&mut config.monitored_directories, &profile_text);
        changed |= replace_system_profile(&mut config.trusted_dev_directories, &profile_text);
        for (monitored, path) in user_directories(&profile) {
            let list =
                if monitored { &mut config.monitored_directories } else { &mut config.trusted_dev_directories };
            changed |= is_dir(&path) && add_unique(list, &path);
        }
    }

    let studios = visual_studio_paths();
    for path in &studios {
        changed |= add_unique(&mut config.trusted_dev_directories, path);
    }

    // The old defaults named these folders without checking that they exist.
    let before = config.trusted_dev_directories.len();
    config.trusted_dev_directories.retain(|p| {
        let stale_64 = eq_ignore_case(p, VS_64) && !is_dir(p);
        let stale_32 = eq_ignore_case(p, VS_32)
            && studios.iter().any(|s| !starts_with_ignore_case(s, VS_32))
            && !["2019", "2022", "2026"].iter().any(|y| Path::new(p).join(y).is_dir());
        !(stale_64 || stale_32)
    });
    changed || config.trusted_dev_directories.len() != before
}

fn replace_system_profile(list: &mut Vec<String>, profile: &str) -> bool {
    let mut changed = false;
    for i in (0..list.len()).rev() {
        let Some(at) = find_ignore_case(&list[i], SYSTEM_PROFILE_MARKER) else { continue };
        let entry = list.remove(i);
        let suffix = entry[at + SYSTEM_PROFILE_MARKER.len()..].trim_start_matches(['\\', '/']);
        let replacement = if suffix.is_empty() { profile.to_owned() } else { format!(r"{profile}\{suffix}") };
        if !contains_ignore_case(list, &replacement) {
            list.insert(i, replacement);
        }
        changed = true;
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replaces_paths_of_the_service_account() {
        let mut list = vec![
            r"C:\WINDOWS\system32\config\systemprofile\Downloads".to_owned(),
            r"C:\Users\me\Desktop".to_owned(),
            r"C:\Windows\System32\config\systemprofile\Desktop".to_owned(),
        ];
        assert!(replace_system_profile(&mut list, r"C:\Users\me"));
        assert_eq!(list, [r"C:\Users\me\Downloads", r"C:\Users\me\Desktop"]);
        assert!(!replace_system_profile(&mut list, r"C:\Users\me"));
    }
}
