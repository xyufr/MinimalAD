//! Everything setup touches outside its own folder. Tests replace all of it.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use minimalad_update::Version;
use minimalad_win32::registry::{Hive, Key, Value, View, delete_tree};
use minimalad_win32::shell::known_folder;
use minimalad_win32::{OwnedHandle, from_wide};
use windows::Win32::Foundation::{HWND, LPARAM, WAIT_OBJECT_0, WPARAM};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE};
use windows::Win32::System::Threading::{TerminateProcess, WaitForSingleObject};
use windows::Win32::UI::Shell::{FOLDERID_LocalAppData, FOLDERID_ProgramData};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindowThreadProcessId, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_ENDSESSION, WM_QUERYENDSESSION,
};
use windows::core::{BOOL, Result};

use crate::target::contains;
use crate::{
    FolderSecurity, SERVICE_FOLDER, SERVICE_PROGRAM_NAME, ServiceControl, SystemFolders, WindowsSecurity,
    WindowsServices, target,
};

pub(crate) const RUN_KEY: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Run";
pub(crate) const UNINSTALL_KEY: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\MinimalAD";
pub(crate) const SETTINGS_KEY: &str = r"Software\MinimalAD";
pub(crate) const RUN_VALUE: &str = "MinimalADTray";
pub(crate) const USER_RUN_VALUE: &str = "MinimalADMonitor";

/// A hive, or for tests a key that stands in for it.
#[derive(Clone, Debug)]
pub struct RegistryRoot {
    pub hive: Hive,
    /// Empty, or a path that ends with a backslash.
    pub prefix: String,
}

impl RegistryRoot {
    pub fn hive(hive: Hive) -> Self {
        Self { hive, prefix: String::new() }
    }

    fn path(&self, key: &str) -> String {
        format!("{}{key}", self.prefix)
    }

    pub(crate) fn open(&self, key: &str) -> Option<Key> {
        Key::open(self.hive, &self.path(key))
    }

    pub(crate) fn create(&self, key: &str) -> Result<Key> {
        Key::create(self.hive, &self.path(key), View::Default)
    }

    pub(crate) fn delete_tree(&self, key: &str) -> Result<()> {
        delete_tree(self.hive, &self.path(key))
    }

    pub(crate) fn delete_value(&self, key: &str, name: &str) -> Result<()> {
        if self.open(key).is_none_or(|k| k.value(name).is_none()) {
            return Ok(());
        }
        self.create(key)?.delete_value(name)
    }

    /// Every value of a key, or `None` when the key does not exist.
    pub(crate) fn values(&self, key: &str) -> Option<Vec<(String, Value)>> {
        let key = self.open(key)?;
        Some(key.value_names().into_iter().filter_map(|n| key.value(&n).map(|v| (n, v))).collect())
    }
}

/// Running copies of MinimalAD.
pub trait Processes {
    /// Closes the programs in `folder`, except this process and the one that started it. Returns those still running.
    /// With `keep_service`, the program of the service goes on running.
    fn close(&self, folder: &Path, keep_service: bool) -> Vec<String>;
}

pub struct WindowsProcesses;

pub struct System<'a> {
    pub services: &'a dyn ServiceControl,
    pub processes: &'a dyn Processes,
    pub security: &'a dyn FolderSecurity,
    pub folders: SystemFolders,
    /// HKEY_LOCAL_MACHINE and HKEY_CURRENT_USER.
    pub machine: RegistryRoot,
    pub user: RegistryRoot,
    /// `C:\ProgramData\MinimalAD`
    pub data_root: PathBuf,
    /// `%LOCALAPPDATA%\MinimalAD`
    pub user_data: PathBuf,
    /// The program that gets installed: this one.
    pub program: PathBuf,
    pub version: Version,
}

impl System<'static> {
    /// This PC. The data folder comes from Windows and never from an environment variable, because uninstalling can
    /// delete it.
    pub fn of_this_pc() -> std::io::Result<Self> {
        let missing = || std::io::Error::other("Windows does not say where program data belongs.");
        static SERVICES: std::sync::LazyLock<WindowsServices> = std::sync::LazyLock::new(WindowsServices::default);
        Ok(System {
            services: &*SERVICES,
            processes: &WindowsProcesses,
            security: &WindowsSecurity,
            folders: SystemFolders::of_this_pc(),
            machine: RegistryRoot::hive(Hive::LocalMachine),
            user: RegistryRoot::hive(Hive::CurrentUser),
            data_root: known_folder(&FOLDERID_ProgramData).ok_or_else(missing)?.join("MinimalAD"),
            user_data: known_folder(&FOLDERID_LocalAppData).ok_or_else(missing)?.join("MinimalAD"),
            program: std::env::current_exe()?,
            version: Version::current(),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edition {
    CSharp,
    Rust,
}

/// What is installed already.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Installed {
    pub folder: PathBuf,
    /// As written by its installer. `None` when that is missing or unreadable.
    pub version: Option<Version>,
    pub edition: Edition,
}

impl Installed {
    /// Whether `program` is part of this installation, and not a portable or downloaded copy.
    pub fn holds(&self, program: &Path) -> bool {
        contains(&self.folder, program)
    }
}

impl System<'_> {
    pub fn installed(&self) -> Option<Installed> {
        let entry = self.machine.open(UNINSTALL_KEY)?;
        let folder = PathBuf::from(entry.text("InstallLocation")?);
        if !target::is_ours(&folder) {
            return None;
        }
        let dot_net = folder.join(SERVICE_FOLDER).join("MinimalAD.Service.dll").is_file()
            || folder.join("ui").join("MinimalAD.dll").is_file();
        let version = entry.text("DisplayVersion").and_then(|v| Version::parse(&v));
        // The native edition starts with version 2.
        let old = version.is_some_and(|v| v < Version::new(2, 0, 0));
        Some(Installed { folder, version, edition: if dot_net || old { Edition::CSharp } else { Edition::Rust } })
    }
}

struct Running {
    id: u32,
    parent: u32,
    name: String,
}

fn running() -> Vec<Running> {
    let mut list = Vec::new();
    // SAFETY: the snapshot is owned right away, and dwSize tells the size of the entry.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).ok().and_then(|h| OwnedHandle::new(h));
        let Some(snapshot) = snapshot else { return list };
        let mut entry = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut more = Process32FirstW(snapshot.raw(), &mut entry).is_ok();
        while more {
            list.push(Running {
                id: entry.th32ProcessID,
                parent: entry.th32ParentProcessID,
                name: from_wide(&entry.szExeFile),
            });
            more = Process32NextW(snapshot.raw(), &mut entry).is_ok();
        }
    }
    list
}

impl Processes for WindowsProcesses {
    fn close(&self, folder: &Path, keep_service: bool) -> Vec<String> {
        let all = running();
        let own = std::process::id();
        let parent = all.iter().find(|p| p.id == own).map(|p| p.parent);
        let mut left = Vec::new();
        for process in all.iter().filter(|p| p.id != own && Some(p.id) != parent) {
            let is = |name: &str| name.eq_ignore_ascii_case(&process.name);
            let named = is("MinimalAD.exe") || is("MinimalAD.UI.exe") || !keep_service && is(SERVICE_PROGRAM_NAME);
            // Copies elsewhere, such as a portable one, are left alone.
            let ours = named && minimalad_win32::process::image_path(process.id).is_some_and(|p| contains(folder, &p));
            if ours && !close(process.id) {
                left.push(process.name.clone());
            }
        }
        left
    }
}

/// Asks like Windows does before a restart, so that a running recording is saved, then ends the process.
fn close(id: u32) -> bool {
    // SAFETY: the handle is owned right away.
    let process = unsafe { OpenProcess(PROCESS_TERMINATE | PROCESS_SYNCHRONIZE, false, id) };
    // SAFETY: as above.
    let Some(process) = process.ok().and_then(|h| unsafe { OwnedHandle::new(h) }) else {
        return minimalad_win32::process::image_path(id).is_none();
    };
    // SAFETY: the handle has SYNCHRONIZE access.
    let ended = |timeout| unsafe { WaitForSingleObject(process.raw(), timeout) } == WAIT_OBJECT_0;

    const CLOSE_APP: isize = 1; // ENDSESSION_CLOSEAPP
    let begin = Instant::now();
    for window in windows_of(id) {
        if begin.elapsed() > Duration::from_secs(5) {
            break;
        }
        for (message, wparam) in [(WM_QUERYENDSESSION, 0), (WM_ENDSESSION, 1)] {
            // SAFETY: the messages carry numbers only, and a window that is gone is an error without effect.
            unsafe {
                SendMessageTimeoutW(window, message, WPARAM(wparam), LPARAM(CLOSE_APP), SMTO_ABORTIFHUNG, 2000, None)
            };
        }
    }
    if ended(3000) {
        return true;
    }
    // SAFETY: the handle has the right to terminate.
    let _ = unsafe { TerminateProcess(process.raw(), 0) };
    ended(3000)
}

fn windows_of(id: u32) -> Vec<HWND> {
    struct Search(u32, Vec<HWND>);
    unsafe extern "system" fn visit(window: HWND, search: LPARAM) -> BOOL {
        // SAFETY: `search` is the structure below, which outlives the enumeration.
        let search = unsafe { &mut *(search.0 as *mut Search) };
        let mut owner = 0;
        // SAFETY: `owner` is a valid output.
        unsafe { GetWindowThreadProcessId(window, Some(&mut owner)) };
        if owner == search.0 {
            search.1.push(window);
        }
        true.into()
    }
    let mut search = Search(id, Vec::new());
    // SAFETY: the callback only runs during this call.
    let _ = unsafe { EnumWindows(Some(visit), LPARAM(&raw mut search as isize)) };
    search.1
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{Lab, TestDir};

    #[test]
    fn recognizes_what_is_installed() {
        let lab = Lab::new();
        let system = lab.system();
        assert_eq!(system.installed(), None);
        let folder = lab.dir.path().join("app");
        lab.install_csharp(&folder, "1.0.11");
        let installed = system.installed().unwrap();
        assert_eq!(installed.edition, Edition::CSharp);
        assert_eq!(installed.version, Some(Version::new(1, 0, 11)));
        std::fs::remove_dir_all(&folder).unwrap();
        assert_eq!(system.installed(), None, "the entry alone does not count");
    }

    /// Closes a process that this test started from its own folder, and nothing else.
    #[test]
    fn closes_only_programs_in_the_folder() {
        let dir = TestDir::new();
        let system = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32");
        let mut started = Vec::new();
        for name in [r"app\MinimalAD.exe", r"application\MinimalAD.exe", r"app\service\MinimalAD.Service.exe"] {
            let program = dir.path().join(name);
            std::fs::create_dir_all(program.parent().unwrap()).unwrap();
            std::fs::copy(system.join("PING.EXE"), &program).unwrap();
            started.push(
                std::process::Command::new(&program)
                    .args(["-n", "30", "127.0.0.1"])
                    .stdout(std::process::Stdio::null())
                    .spawn()
                    .unwrap(),
            );
        }
        // These are children of this test, not its parent, so they qualify.
        let app = dir.path().join("app");
        let left = WindowsProcesses.close(&app, true);
        assert!(left.is_empty(), "{left:?}");
        assert!(started[0].try_wait().unwrap().is_some());
        assert!(started[1].try_wait().unwrap().is_none(), "another folder with a similar name");
        assert!(started[2].try_wait().unwrap().is_none(), "an update has just started the service");
        let left = WindowsProcesses.close(&app, false);
        assert!(left.is_empty(), "{left:?}");
        assert!(started[2].try_wait().unwrap().is_some());
        started[1].kill().unwrap();
        started[1].wait().unwrap();
    }
}
