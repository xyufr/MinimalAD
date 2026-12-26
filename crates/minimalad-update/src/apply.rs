//! Hands a verified download over to its installer, or replaces a portable copy.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use minimalad_win32::process::{Child, LaunchError, quote_argument, run_elevated};

use crate::{Result, UpdateError, VerifiedUpdate};

/// Added to the name of the program that a portable update replaced.
pub const PORTABLE_BACKUP_SUFFIX: &str = ".old";

/// The command line for the new version. `--update --wait-pid` is what the C# version uses too, so each edition can
/// update the other. The hash lets the elevated program check that it still is the file that was approved.
pub fn installer_arguments(sha256: &str, install_dir: Option<&Path>) -> String {
    let mut arguments = format!("--update --wait-pid {} --expect-sha256 {sha256}", std::process::id());
    if let Some(dir) = install_dir {
        arguments.push_str(" --install-dir ");
        arguments.push_str(&quote_argument(&dir.to_string_lossy()));
    }
    arguments
}

/// Starts the new version with administrator rights, which shows the UAC prompt and returns once it is answered.
///
/// After `Ok` the program must exit without dropping `update` first: the new version waits for that, installs itself
/// and starts again. When installing fails, it puts the old files back and starts those.
pub fn start_installer(update: &VerifiedUpdate, install_dir: Option<&Path>) -> Result<Child> {
    run_elevated(&update.path, &installer_arguments(&update.sha256, install_dir), false).map_err(|e| match e {
        LaunchError::Declined => UpdateError::Declined,
        LaunchError::Failed(_) => UpdateError::Launch(e.to_string()),
    })
}

fn backup_of(program: &Path) -> PathBuf {
    let mut name = OsString::from(program.file_name().unwrap_or_default());
    name.push(PORTABLE_BACKUP_SUFFIX);
    program.with_file_name(name)
}

/// Replaces a portable `program`, which may be running, and keeps the old one next to it until
/// [`remove_portable_backup`]. On failure the old program is back in its place.
pub fn replace_portable(update: &VerifiedUpdate, program: &Path) -> Result<()> {
    replace_file(&update.path, &update.sha256, program)
}

fn replace_file(new: &Path, sha256: &str, program: &Path) -> Result<()> {
    let backup = backup_of(program);
    if backup.exists() {
        std::fs::remove_file(&backup)?;
    }
    // Windows allows renaming a running program, but not overwriting it.
    std::fs::rename(program, &backup)?;
    let placed = std::fs::copy(new, program)
        .map_err(UpdateError::from)
        .and_then(|_| crate::open_verified(program, sha256).map(drop));
    if let Err(e) = placed {
        let _ = std::fs::remove_file(program);
        std::fs::rename(&backup, program)?;
        return Err(e);
    }
    Ok(())
}

/// Call at the start of a portable copy. The old program may still be closing, so failing is fine.
pub fn remove_portable_backup(program: &Path) {
    let _ = std::fs::remove_file(backup_of(program));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TestDir;
    use sha2::{Digest, Sha256};

    #[test]
    fn builds_the_command_line() {
        let pid = std::process::id();
        assert_eq!(installer_arguments("ab", None), format!("--update --wait-pid {pid} --expect-sha256 ab"));
        assert!(
            installer_arguments("ab", Some(Path::new(r"D:\My Apps\MinimalAD")))
                .ends_with(r#" --install-dir "D:\My Apps\MinimalAD""#)
        );
    }

    #[test]
    fn portable_update_replaces_or_puts_back() {
        let dir = TestDir::new();
        let (program, new) = (dir.path().join("MinimalAD.exe"), dir.path().join("new.exe"));
        std::fs::write(&program, "old").unwrap();
        std::fs::write(&new, "new").unwrap();

        assert!(replace_file(&new, &"0".repeat(64), &program).is_err());
        assert_eq!(std::fs::read_to_string(&program).unwrap(), "old");
        assert!(replace_file(&dir.path().join("missing.exe"), "", &program).is_err());
        assert_eq!(std::fs::read_to_string(&program).unwrap(), "old");
        assert!(!backup_of(&program).exists());

        let hash: String = Sha256::digest(b"new").iter().map(|b| format!("{b:02x}")).collect();
        replace_file(&new, &hash, &program).unwrap();
        assert_eq!(std::fs::read_to_string(&program).unwrap(), "new");
        assert_eq!(std::fs::read_to_string(backup_of(&program)).unwrap(), "old");
        remove_portable_backup(&program);
        assert!(!backup_of(&program).exists());
    }
}
