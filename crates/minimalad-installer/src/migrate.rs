//! Takes over the data of the C# version.
//!
//! Both versions use the same files, so nothing has to be converted. This makes a backup once, checks that everything
//! can be read, and says what cannot. The originals are never changed.

use std::fs::OpenOptions;
use std::io::{self, Read};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use minimalad_core::config::MinimalAdConfig;
use minimalad_core::paths;
use minimalad_core::time::Ticks;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use windows::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT};

use crate::target::is_link;

const MARKER: &str = "migration-2.json";
const BACKUP_FOLDER: &str = "backup";
/// Far above real sizes. Everybody may write in ProgramData, so a file there can be anything.
const MAX_FILE_BYTES: u64 = 16 * 1024 * 1024;
const MAX_FILES: usize = 10_000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ConfigState {
    #[default]
    Missing,
    Good,
    /// Not readable. The program then starts with its defaults, and the file stays in the backup.
    Broken,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MigrationReport {
    /// False when there was nothing to do, also because it was done before.
    pub migrated: bool,
    pub backup: Option<PathBuf>,
    pub config: ConfigState,
    pub quarantine_items: usize,
    pub quarantine_unreadable: usize,
    pub signature_files: usize,
    pub signature_files_unreadable: usize,
    pub history_entries: usize,
    pub history_entries_unreadable: usize,
}

fn at(path: &Path, e: impl std::fmt::Display) -> String {
    format!("{}: {e}", path.display())
}

/// Backs up and checks the data in `root`. On failure the unfinished backup is removed again.
pub fn migrate(root: &Path, now: Ticks) -> Result<MigrationReport, String> {
    let config = paths::config_file(root);
    if std::fs::symlink_metadata(root.join(MARKER)).is_ok() || std::fs::symlink_metadata(&config).is_err() {
        return Ok(MigrationReport::default());
    }
    if is_link(root).map_err(|e| at(root, e))? {
        return Err(at(root, "is a link to another place"));
    }
    let backups = root.join(BACKUP_FOLDER);
    let created_parent = !backups.exists();
    let c = now.calendar();
    let backup = backups
        .join(format!("csharp-{:04}{:02}{:02}-{:02}{:02}{:02}", c.year, c.month, c.day, c.hour, c.minute, c.second));
    if created_parent {
        std::fs::create_dir(&backups).map_err(|e| at(&backups, e))?;
    } else if is_link(&backups).map_err(|e| at(&backups, e))? {
        return Err(at(&backups, "is a link to another place"));
    }
    // Fails when it exists. From here on everything in this folder is a copy made below, so it may be deleted.
    std::fs::create_dir(&backup).map_err(|e| at(&backup, e))?;
    let result = back_up(root, &backup).and_then(|()| {
        let mut report = MigrationReport { migrated: true, backup: Some(backup.clone()), ..Default::default() };
        check(root, &mut report);
        let json = serde_json::to_vec_pretty(&report).map_err(|e| e.to_string())?;
        // The marker comes last. Without it, the next installation starts over.
        write_new(&root.join(MARKER), &json).map_err(|e| at(&root.join(MARKER), e))?;
        Ok(report)
    });
    if result.is_err() {
        let _ = std::fs::remove_dir_all(&backup);
        if created_parent {
            let _ = std::fs::remove_dir(&backups);
        }
    }
    result
}

fn write_new(path: &Path, content: &[u8]) -> io::Result<()> {
    let mut file = OpenOptions::new().write(true).create_new(true).open(path)?;
    io::Write::write_all(&mut file, content)?;
    file.sync_all()
}

/// Takes back a migration, because the installation it was part of failed.
pub(crate) fn undo(root: &Path, backup: &Path) -> Result<(), String> {
    let marker = root.join(MARKER);
    std::fs::remove_file(&marker).map_err(|e| at(&marker, e))?;
    std::fs::remove_dir_all(backup).map_err(|e| at(backup, e))?;
    let _ = std::fs::remove_dir(root.join(BACKUP_FOLDER)); // Only when no older backup is in it.
    Ok(())
}

/// Reads an ordinary file of a sensible size. A link is opened itself instead of its target, and then refused.
fn read(path: &Path) -> io::Result<Vec<u8>> {
    let file = OpenOptions::new().read(true).custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0).open(path)?;
    let info = file.metadata()?;
    if !info.is_file() || info.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
        return Err(io::Error::other("not an ordinary file"));
    }
    let mut content = Vec::new();
    file.take(MAX_FILE_BYTES + 1).read_to_end(&mut content)?;
    if content.len() as u64 > MAX_FILE_BYTES {
        return Err(io::Error::other("unexpectedly large"));
    }
    Ok(content)
}

/// Ordinary files in a folder, sorted by name. Empty when the folder does not exist or is a link.
fn files(folder: &Path) -> Vec<PathBuf> {
    if is_link(folder).unwrap_or(true) {
        return Vec::new();
    }
    let Ok(entries) = std::fs::read_dir(folder) else { return Vec::new() };
    let mut found: Vec<PathBuf> = entries
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .map(|e| e.path())
        .take(MAX_FILES)
        .collect();
    found.sort();
    found
}

fn has_suffix(path: &Path, suffix: &str) -> bool {
    path.file_name().is_some_and(|n| n.to_string_lossy().to_ascii_lowercase().ends_with(suffix))
}

/// Copies settings, history, signatures and the list of the quarantine. The quarantined files themselves can be
/// large and are never touched, and the scan cache is rebuilt when needed.
fn back_up(root: &Path, backup: &Path) -> Result<(), String> {
    let config = paths::config_file(root);
    // The settings must be in the backup. An unreadable one of the others only counts as unreadable.
    let content = read(&config).map_err(|e| at(&config, e))?;
    let copy = paths::config_file(backup);
    write_new(&copy, &content).map_err(|e| at(&copy, e))?;
    for (from, to, only) in [
        (paths::logs_dir(root), paths::logs_dir(backup), ""),
        (paths::signatures_dir(root), paths::signatures_dir(backup), ""),
        (paths::quarantine_dir(root), paths::quarantine_dir(backup), ".meta.json"),
    ] {
        let sources: Vec<PathBuf> = files(&from).into_iter().filter(|p| has_suffix(p, only)).collect();
        if sources.is_empty() {
            continue;
        }
        std::fs::create_dir(&to).map_err(|e| at(&to, e))?;
        for source in sources {
            if let Ok(content) = read(&source) {
                let copy = to.join(source.file_name().unwrap_or_default());
                write_new(&copy, &content).map_err(|e| at(&copy, e))?;
            }
        }
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
#[allow(dead_code, reason = "only checked for being there")]
struct QuarantineItem {
    id: String,
    original_path: String,
    threat_name: String,
    original_size: i64,
    quarantined_utc: String,
    vault_file_path: String,
}

fn check(root: &Path, report: &mut MigrationReport) {
    report.config = match read(&paths::config_file(root)) {
        Ok(content) if std::str::from_utf8(&content).is_ok_and(|t| MinimalAdConfig::from_json(t).is_ok()) => {
            ConfigState::Good
        }
        _ => ConfigState::Broken,
    };
    for path in files(&paths::quarantine_dir(root)).iter().filter(|p| has_suffix(p, ".meta.json")) {
        let item = read(path).ok().and_then(|c| serde_json::from_slice::<QuarantineItem>(&c).ok());
        // A list entry is only worth something together with its file.
        if item.is_some_and(|i| Path::new(&i.vault_file_path).is_file()) {
            report.quarantine_items += 1;
        } else {
            report.quarantine_unreadable += 1;
        }
    }
    for path in files(&paths::signatures_dir(root)) {
        let Ok(content) = read(&path) else {
            report.signature_files_unreadable += 1;
            continue;
        };
        let good = if has_suffix(&path, ".json") {
            serde_json::from_slice::<Value>(&content).is_ok()
        } else {
            std::str::from_utf8(&content).is_ok()
        };
        *(if good { &mut report.signature_files } else { &mut report.signature_files_unreadable }) += 1;
    }
    let history = read(&paths::logs_dir(root).join("defender-spikes.jsonl")).unwrap_or_default();
    for line in history.split(|b| *b == b'\n').map(<[u8]>::trim_ascii).filter(|l| !l.is_empty()) {
        let good = serde_json::from_slice::<Value>(line).is_ok();
        *(if good { &mut report.history_entries } else { &mut report.history_entries_unreadable }) += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{TestDir, files as names};

    fn time() -> Ticks {
        Ticks::parse_iso("2026-12-26T10:20:30Z").unwrap()
    }

    fn fill(root: &Path) {
        for folder in ["logs", "signatures", "quarantine"] {
            std::fs::create_dir_all(root.join(folder)).unwrap();
        }
        let write = |name: &str, content: &str| std::fs::write(root.join(name), content).unwrap();
        // Written by the C# version, with a setting that this version does not know.
        write("config.json", "\u{feff}{\"Language\":\"fr-FR\",\"AutoUpdateIntervalHours\":6,\"Future\":{\"A\":1}}");
        write(r"logs\defender-spikes.jsonl", "{\"a\":1}\r\n\r\n{\"a\":2}\n{\"a\":");
        write(r"signatures\manifest.json", "{}");
        write(r"signatures\minimalad-base.hdb", "abc:1:Test");
        write(r"quarantine\1.madq", "xxxx");
        let item = serde_json::json!({
            "Id": "1", "OriginalPath": "C:\\x.exe", "ThreatName": "Test", "OriginalSize": 4,
            "QuarantinedUtc": "2026-12-01T00:00:00+00:00", "VaultFilePath": root.join(r"quarantine\1.madq"),
        });
        write(r"quarantine\1.meta.json", &item.to_string());
        write(r"quarantine\2.meta.json", "broken");
        write("scan-cache.json", "{}");
    }

    #[test]
    fn backs_up_once_and_checks() {
        let dir = TestDir::new();
        let root = dir.path();
        fill(root);
        let before: Vec<_> = names(root).iter().map(|n| (n.clone(), std::fs::read(root.join(n)).unwrap())).collect();
        let report = migrate(root, time()).unwrap();
        let backup = root.join(r"backup\csharp-20261226-102030");
        let expected = MigrationReport {
            migrated: true,
            backup: Some(backup.clone()),
            config: ConfigState::Good,
            quarantine_items: 1,
            quarantine_unreadable: 1,
            signature_files: 2,
            signature_files_unreadable: 0,
            history_entries: 2,
            history_entries_unreadable: 1,
        };
        assert_eq!(report, expected);
        for (name, content) in &before {
            assert_eq!(&std::fs::read(root.join(name)).unwrap(), content, "{name} was changed");
        }
        let copied = names(&backup);
        assert_eq!(copied.len(), 6, "{copied:?}");
        assert!(copied.iter().all(|n| !n.ends_with(".madq") && !n.contains("scan-cache")));

        assert_eq!(migrate(root, time()).unwrap(), MigrationReport::default(), "only once");
        assert_eq!(std::fs::read_dir(root.join("backup")).unwrap().count(), 1);
    }

    #[test]
    fn a_broken_config_is_kept_and_reported() {
        let dir = TestDir::new();
        std::fs::write(dir.path().join("config.json"), "{ not json").unwrap();
        let report = migrate(dir.path(), time()).unwrap();
        assert_eq!(report.config, ConfigState::Broken);
        assert_eq!(std::fs::read_to_string(dir.path().join("config.json")).unwrap(), "{ not json");
        assert_eq!(std::fs::read_to_string(report.backup.unwrap().join("config.json")).unwrap(), "{ not json");
    }

    #[test]
    fn nothing_to_migrate() {
        let dir = TestDir::new();
        assert_eq!(migrate(dir.path(), time()).unwrap(), MigrationReport::default());
        assert_eq!(migrate(&dir.path().join("none"), time()).unwrap(), MigrationReport::default());
        assert!(names(dir.path()).is_empty());
    }

    #[test]
    fn a_failure_removes_the_unfinished_backup() {
        let dir = TestDir::new();
        fill(dir.path());
        // Too large to be a real one, so the backup cannot be completed.
        let config = std::fs::File::create(dir.path().join("config.json")).unwrap();
        config.set_len(MAX_FILE_BYTES + 1).unwrap();
        assert!(migrate(dir.path(), time()).is_err());
        assert!(!dir.path().join("backup").exists());
        assert!(!dir.path().join(MARKER).exists());
    }

    #[test]
    fn an_earlier_backup_is_never_touched() {
        let dir = TestDir::new();
        fill(dir.path());
        let earlier = dir.path().join(r"backup\csharp-20261226-102030");
        std::fs::create_dir_all(&earlier).unwrap();
        std::fs::write(earlier.join("config.json"), "precious").unwrap();
        assert!(migrate(dir.path(), time()).is_err(), "same second");
        assert_eq!(std::fs::read_to_string(earlier.join("config.json")).unwrap(), "precious");
    }

    #[test]
    fn links_are_not_followed() {
        let (dir, other) = (TestDir::new(), TestDir::new());
        fill(dir.path());
        std::fs::write(other.path().join("secret.txt"), "secret").unwrap();
        std::fs::remove_dir_all(dir.path().join("logs")).unwrap();
        crate::test_support::junction(&dir.path().join("logs"), other.path());
        let backup = migrate(dir.path(), time()).unwrap().backup.unwrap();
        assert!(!backup.join("logs").exists());

        let linked = TestDir::new();
        fill(linked.path());
        crate::test_support::junction(&linked.path().join("backup"), other.path());
        assert!(migrate(linked.path(), time()).is_err());
        assert_eq!(names(other.path()), ["secret.txt"]);
    }
}
