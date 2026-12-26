//! Removes the program. Goes on when a part fails, and reports what is left.

use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use minimalad_win32::shell::known_folder;
use windows::Win32::System::Threading::CREATE_NO_WINDOW;
use windows::Win32::UI::Shell::{FOLDERID_System, FOLDERID_Windows};

use crate::install::{delete_at_restart, is_set_aside};
use crate::system::{RUN_KEY, RUN_VALUE, SETTINGS_KEY, UNINSTALL_KEY, USER_RUN_VALUE};
use crate::target::{check_shape, contains, is_link, is_ours};
use crate::{PROGRAM_NAME, SERVICE_FOLDER, SetupError, Step, System};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UninstallReport {
    pub folder: PathBuf,
    /// What could not be removed, for the user to read.
    pub left: Vec<String>,
    /// This program runs from the folder. Call [`schedule_self_delete`] right before exiting.
    pub delete_self: bool,
}

/// Removes service, program and registry entries, and with `purge` also settings, quarantine and history.
/// Without `folder` it uses the registered one. Needs administrator rights when `system` is the real one.
pub fn uninstall(system: &System, folder: Option<&Path>, purge: bool) -> Result<UninstallReport, SetupError> {
    let registered = system.installed().map(|i| i.folder);
    let wanted =
        folder.map(Path::to_path_buf).or_else(|| registered.clone()).unwrap_or_else(minimalad_core::paths::program_dir);
    let folder = check_shape(&wanted, &system.folders).map_err(SetupError::InvalidFolder)?;
    if let Some(registered) = registered.filter(|r| !(contains(r, &folder) && contains(&folder, r))) {
        // The service and the registry entries belong to the other copy.
        let message = format!("MinimalAD is installed in {}.", registered.display());
        return Err(SetupError::Failed { step: Step::Check, message, left_behind: Vec::new() });
    }

    let mut left = Vec::new();
    let mut note = |what: &str, result: Result<(), String>| {
        if let Err(e) = result {
            left.push(format!("{what}: {e}"));
        }
    };
    let services = system.services;
    note("service", services.stop().map_err(|e| e.message()));
    for name in system.processes.close(&folder, false) {
        note(&name, Err("is still running".into()));
    }
    note("service", services.delete().map_err(|e| e.message()));

    let (machine, user) = (&system.machine, &system.user);
    note("start with Windows", machine.delete_value(RUN_KEY, RUN_VALUE).map_err(|e| e.message()));
    note("start with Windows", user.delete_value(RUN_KEY, USER_RUN_VALUE).map_err(|e| e.message()));
    note("list of installed apps", machine.delete_tree(UNINSTALL_KEY).map_err(|e| e.message()));

    let mut delete_self = false;
    if is_ours(&folder) {
        // `ui`, `setup` and `clamav` come from the developer installation of the C# version.
        for name in [SERVICE_FOLDER, "ui", "setup", "clamav"] {
            let path = folder.join(name);
            // Our own program can be in there when the C# layout was used.
            delete_self |= contains(&path, &system.program);
            note(&path.display().to_string(), remove(&path));
        }
        let entries = std::fs::read_dir(&folder).into_iter().flatten().flatten();
        for path in entries.map(|e| e.path()) {
            let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
            if !name.eq_ignore_ascii_case(PROGRAM_NAME) && !is_set_aside(&name) {
                continue;
            }
            if contains(&path, &system.program) {
                delete_self = true;
            } else {
                note(&path.display().to_string(), remove(&path));
            }
        }
        // Only when empty: anything else in there is not ours.
        if std::fs::remove_dir(&folder).is_err() && !delete_self {
            note(&folder.display().to_string(), Err("contains other files".into()));
        }
    }

    if purge {
        note("settings", user.delete_tree(SETTINGS_KEY).map_err(|e| e.message()));
        for path in [&system.data_root, &system.user_data] {
            // A last check of the name, because everything below is deleted.
            if path.file_name().is_some_and(|n| n.eq_ignore_ascii_case("MinimalAD")) {
                note(&path.display().to_string(), remove(path));
            }
        }
    }
    Ok(UninstallReport { folder, left, delete_self })
}

/// Deletes a file or folder. Of a link only the link itself is deleted.
fn remove(path: &Path) -> Result<(), String> {
    let result = match std::fs::symlink_metadata(path) {
        Err(e) => Err(e),
        Ok(info) if info.is_dir() && !is_link(path).unwrap_or(false) => std::fs::remove_dir_all(path),
        Ok(info) if info.is_file() => std::fs::remove_file(path),
        Ok(_) => std::fs::remove_dir(path).or_else(|_| std::fs::remove_file(path)),
    };
    match result {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
        _ => Ok(()),
    }
}

/// Moves the running `program` out of `folder` and removes that. Windows deletes the moved file at the next restart.
/// Returns false when that is not possible, for example because Windows is on another drive.
pub(crate) fn move_away(program: &Path, folder: &Path) -> bool {
    let temp = known_folder(&FOLDERID_Windows).map(|w| w.join("Temp"));
    temp.is_some_and(|temp| move_to(program, folder, &temp).inspect(|new| delete_at_restart(new)).is_some())
}

fn move_to(program: &Path, folder: &Path, temp: &Path) -> Option<PathBuf> {
    if !contains(folder, program) || program.parent().is_none_or(|p| contains(p, temp)) {
        return None;
    }
    let id = windows::core::GUID::new().ok()?.to_u128();
    let new = temp.join(format!("MinimalAD-{id:032x}.tmp"));
    std::fs::rename(program, &new).ok()?;
    // The C# layout has the program one level deeper. Folders with other files stay.
    for path in program.ancestors().skip(1).take_while(|p| contains(folder, p)) {
        let _ = std::fs::remove_dir(path);
    }
    Some(new)
}

/// Deletes `program` as soon as it has ended, and then its folder when that is empty.
///
/// Windows cannot delete a running program, so a hidden command line waits for it. It tries for about half a minute.
pub fn schedule_self_delete(program: &Path, folder: &Path) -> std::io::Result<()> {
    let special = |p: &Path| p.to_str().is_none_or(|t| t.contains(['%', '"', '\r', '\n']));
    if special(program) || special(folder) || !contains(folder, program) {
        return Err(std::io::Error::other("The program folder has an unusual name."));
    }
    let system = known_folder(&FOLDERID_System).ok_or_else(|| std::io::Error::other("No system folder."))?;
    let (program, folder) = (program.display(), folder.display());
    let script = format!(
        "for /l %i in (1,1,30) do @if exist \"{program}\" (ping.exe -n 2 127.0.0.1 >nul & del /f /q \"{program}\" 2>nul) \
         & rd \"{folder}\" 2>nul"
    );
    Command::new(system.join("cmd.exe"))
        .raw_arg(format!("/d /s /c \"{script}\""))
        // Not the program folder, which could not be deleted then. Also where ping.exe is found first.
        .current_dir(&system)
        .creation_flags(CREATE_NO_WINDOW.0)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{Lab, SERVICE_BYTES, TestDir, files};
    use crate::{Options, PathProblem};
    use std::sync::atomic::AtomicBool;
    use std::time::{Duration, Instant};

    fn installed() -> (Lab, PathBuf) {
        let lab = Lab::new();
        let app = lab.dir.path().join("app");
        let options = Options { install_dir: app.clone(), ..Options::default() };
        crate::install(&lab.system(), &options, SERVICE_BYTES, &mut |_| {}, &AtomicBool::new(false)).unwrap();
        lab.user.create(RUN_KEY).unwrap().set_text(USER_RUN_VALUE, "x").unwrap();
        lab.user.create(SETTINGS_KEY).unwrap().set_text("Theme", "Dark").unwrap();
        (lab, app)
    }

    #[test]
    fn removes_the_program_and_keeps_data() {
        let (lab, app) = installed();
        let report = uninstall(&lab.system(), None, false).unwrap();
        assert_eq!(report, UninstallReport { folder: app.clone(), left: vec![], delete_self: false });
        assert!(!app.exists());
        assert!(lab.services.0.borrow().config.is_none());
        assert!(lab.machine.open(UNINSTALL_KEY).is_none());
        assert!(lab.machine.open(RUN_KEY).unwrap().text(RUN_VALUE).is_none());
        assert!(lab.user.open(RUN_KEY).unwrap().text(USER_RUN_VALUE).is_none());
        assert!(lab.user.open(SETTINGS_KEY).is_some());
        assert_eq!(files(&lab.data()).len(), 4);
        // Again, with nothing installed.
        assert_eq!(uninstall(&lab.system(), Some(&app), false).unwrap().left, Vec::<String>::new());
    }

    #[test]
    fn purges_data_on_request() {
        let (lab, _) = installed();
        // What a link points to is not ours.
        let other = lab.dir.path().join("other");
        std::fs::create_dir(&other).unwrap();
        std::fs::write(other.join("keep.txt"), "x").unwrap();
        crate::test_support::junction(&lab.data().join("link"), &other);
        assert!(uninstall(&lab.system(), None, true).unwrap().left.is_empty());
        assert!(!lab.data().exists());
        assert!(lab.user.open(SETTINGS_KEY).is_none());
        assert!(other.join("keep.txt").exists());
    }

    #[test]
    fn purges_nothing_with_another_name() {
        let (lab, _) = installed();
        let mut system = lab.system();
        system.data_root = lab.dir.path().to_path_buf();
        uninstall(&system, None, true).unwrap();
        assert!(lab.data().exists());
    }

    #[test]
    fn keeps_foreign_files() {
        let (lab, app) = installed();
        std::fs::write(app.join("notes.txt"), "mine").unwrap();
        let report = uninstall(&lab.system(), None, false).unwrap();
        assert_eq!(report.left.len(), 1, "{:?}", report.left);
        assert_eq!(files(&app), ["notes.txt"]);

        let (lab, _) = installed();
        let folder = lab.dir.path().join("documents");
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join("thesis.docx"), "x").unwrap();
        let before = lab.snapshot();
        assert!(uninstall(&lab.system(), Some(&folder), true).is_err(), "not where it is installed");
        let windows = Path::new(r"C:\Windows");
        let refused = SetupError::InvalidFolder(PathProblem::SystemFolder);
        assert_eq!(uninstall(&lab.system(), Some(windows), true), Err(refused));
        assert_eq!(before, lab.snapshot());
    }

    #[test]
    fn goes_on_after_a_failure() {
        let (lab, app) = installed();
        {
            let mut services = lab.services.0.borrow_mut();
            services.fail_at = Some(services.calls);
        }
        let report = uninstall(&lab.system(), None, false).unwrap();
        assert_eq!(report.left.len(), 1);
        assert!(!app.exists() && lab.services.0.borrow().config.is_none());
    }

    #[test]
    fn leaves_the_running_program_for_later() {
        let (lab, app) = installed();
        let mut system = lab.system();
        system.program = app.join(PROGRAM_NAME);
        let report = uninstall(&system, None, false).unwrap();
        assert!(report.delete_self && report.left.is_empty());
        assert_eq!(files(&app), [PROGRAM_NAME]);
    }

    #[test]
    fn moves_a_running_program_away() {
        let dir = TestDir::new();
        let (folder, temp) = (dir.path().join("app"), dir.path().join("temp"));
        std::fs::create_dir_all(folder.join("ui")).unwrap();
        std::fs::create_dir(&temp).unwrap();
        let program = folder.join("ui").join(PROGRAM_NAME);
        std::fs::copy(known_folder(&FOLDERID_System).unwrap().join("PING.EXE"), &program).unwrap();
        let mut running = Command::new(&program).args(["-n", "20", "127.0.0.1"]).stdout(Stdio::null()).spawn().unwrap();
        let moved = move_to(&program, &folder, &temp);
        let still_running = running.try_wait().unwrap().is_none();
        running.kill().unwrap();
        running.wait().unwrap();
        assert!(still_running && moved.unwrap().is_file());
        assert!(!folder.exists());
        assert_eq!(move_to(&temp.join("x.exe"), &folder, &temp), None);
    }

    #[test]
    fn deletes_a_program_after_it_ended() {
        let dir = TestDir::new();
        let folder = dir.path().join("My App & more (é)");
        std::fs::create_dir(&folder).unwrap();
        let program = folder.join(PROGRAM_NAME);
        let system = known_folder(&FOLDERID_System).unwrap();
        std::fs::copy(system.join("PING.EXE"), &program).unwrap();
        // Runs for about two seconds and locks its file meanwhile.
        let mut running = Command::new(&program).args(["-n", "3", "127.0.0.1"]).stdout(Stdio::null()).spawn().unwrap();
        schedule_self_delete(&program, &folder).unwrap();
        std::thread::sleep(Duration::from_millis(500));
        assert!(program.exists());
        running.wait().unwrap();
        let begin = Instant::now();
        while folder.exists() && begin.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(100));
        }
        assert!(!folder.exists());
        assert!(schedule_self_delete(Path::new(r"C:\%x%\a.exe"), Path::new(r"C:\%x%")).is_err());
        assert!(schedule_self_delete(Path::new(r"C:\a\a.exe"), Path::new(r"C:\b")).is_err());
    }
}
