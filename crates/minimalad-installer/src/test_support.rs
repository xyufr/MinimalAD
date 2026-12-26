//! A pretend PC for tests: temporary folders, keys below `HKCU\Software\MinimalAD-Test-…` and a fake service.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use minimalad_update::Version;
use minimalad_win32::registry::{Hive, Value, delete_tree};
use windows::Win32::Foundation::E_FAIL;
use windows::core::{Error, Result};

use crate::system::{RUN_KEY, RUN_VALUE, UNINSTALL_KEY};
use crate::{
    FailureActions, FolderSecurity, Processes, RegistryRoot, ServiceConfig, ServiceControl, ServiceState, System,
    SystemFolders,
};

pub const SERVICE_BYTES: &[u8] = b"MZ new service";

fn unique() -> String {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    format!("{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed))
}

pub struct TestDir(PathBuf);

impl TestDir {
    pub fn new() -> Self {
        // The long form, because the temporary folder is often given with a short name.
        let temp = std::fs::canonicalize(std::env::temp_dir()).unwrap();
        let temp = PathBuf::from(temp.to_str().unwrap().trim_start_matches(r"\\?\"));
        let path = temp.join(format!("minimalad-setup-test-{}", unique()));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub fn junction(link: &Path, target: &Path) {
    let done = std::process::Command::new("cmd").args(["/d", "/c", "mklink", "/J"]).arg(link).arg(target).output();
    assert!(done.unwrap().status.success());
}

/// Relative paths of all files, sorted.
pub fn files(root: &Path) -> Vec<String> {
    fn visit(root: &Path, folder: &Path, found: &mut Vec<String>) {
        for entry in std::fs::read_dir(folder).unwrap().flatten() {
            if entry.file_type().unwrap().is_dir() {
                visit(root, &entry.path(), found);
            } else {
                found.push(entry.path().strip_prefix(root).unwrap().display().to_string());
            }
        }
    }
    let mut found = Vec::new();
    visit(root, root, &mut found);
    found.sort();
    found
}

pub struct FakeSecurity(pub bool);

impl FolderSecurity for FakeSecurity {
    fn only_admins_can_write(&self, _: &Path) -> std::io::Result<bool> {
        Ok(self.0)
    }
}

#[derive(Default)]
pub struct FakeProcesses(pub RefCell<Vec<(PathBuf, bool)>>);

impl Processes for FakeProcesses {
    fn close(&self, folder: &Path, keep_service: bool) -> Vec<String> {
        self.0.borrow_mut().push((folder.to_path_buf(), keep_service));
        Vec::new()
    }
}

#[derive(Default)]
pub struct FakeState {
    pub config: Option<ServiceConfig>,
    pub running: bool,
    pub calls: u32,
    /// The number of the one call that fails.
    pub fail_at: Option<u32>,
    pub log: Vec<&'static str>,
}

#[derive(Default)]
pub struct FakeServices(pub RefCell<FakeState>);

impl FakeServices {
    fn call(&self, name: &'static str) -> Result<std::cell::RefMut<'_, FakeState>> {
        let mut state = self.0.borrow_mut();
        let number = state.calls;
        state.calls += 1;
        state.log.push(name);
        if state.fail_at == Some(number) { Err(Error::new(E_FAIL, "test failure")) } else { Ok(state) }
    }
}

fn missing() -> Error {
    Error::new(E_FAIL, "no such service")
}

impl ServiceControl for FakeServices {
    fn state(&self) -> Result<Option<ServiceState>> {
        let state = self.call("state")?;
        Ok(state.config.as_ref().map(|_| if state.running { ServiceState::Running } else { ServiceState::Stopped }))
    }
    fn config(&self) -> Result<Option<ServiceConfig>> {
        Ok(self.call("config")?.config.clone())
    }
    fn create(&self, config: &ServiceConfig) -> Result<()> {
        let mut state = self.call("create")?;
        if state.config.is_some() {
            return Err(Error::new(E_FAIL, "exists already"));
        }
        state.config = Some(config.clone());
        Ok(())
    }
    fn change(&self, config: &ServiceConfig) -> Result<()> {
        let mut state = self.call("change")?;
        *state.config.as_mut().ok_or_else(missing)? = config.clone();
        Ok(())
    }
    fn delete(&self) -> Result<()> {
        let mut state = self.call("delete")?;
        state.config = None;
        Ok(())
    }
    fn start(&self) -> Result<()> {
        let mut state = self.call("start")?;
        let command = state.config.as_ref().ok_or_else(missing)?.command.clone();
        // The program has to be there when it is started, also when rolling back.
        if !Path::new(command.trim_matches('"')).is_file() {
            return Err(Error::new(E_FAIL, "the program is missing"));
        }
        state.running = true;
        Ok(())
    }
    fn stop(&self) -> Result<()> {
        self.call("stop")?.running = false;
        Ok(())
    }
}

type Values = Option<Vec<(String, Value)>>;

#[derive(Debug, PartialEq)]
pub struct Snapshot {
    files: BTreeMap<String, Vec<u8>>,
    folders: Vec<bool>,
    registry: [Values; 2],
    service: Option<ServiceConfig>,
    running: bool,
}

pub struct Lab {
    pub dir: TestDir,
    pub services: FakeServices,
    pub closed: FakeProcesses,
    pub machine: RegistryRoot,
    pub user: RegistryRoot,
    key: String,
}

impl Lab {
    pub fn new() -> Self {
        let dir = TestDir::new();
        std::fs::create_dir(dir.path().join("download")).unwrap();
        std::fs::write(dir.path().join(r"download\MinimalAD.exe"), "MZ new program").unwrap();
        let key = format!(r"Software\MinimalAD-Test-Setup-{}", unique());
        let root = |name: &str| RegistryRoot { hive: Hive::CurrentUser, prefix: format!(r"{key}\{name}\") };
        let (machine, user) = (root("machine"), root("user"));
        machine.create(RUN_KEY).unwrap().set_text("Other", "stays").unwrap();
        Self { dir, services: Default::default(), closed: Default::default(), machine, user, key }
    }

    pub fn data(&self) -> PathBuf {
        self.dir.path().join(r"ProgramData\MinimalAD")
    }

    pub fn system(&self) -> System<'_> {
        System {
            services: &self.services,
            processes: &self.closed,
            security: &FakeSecurity(true),
            folders: SystemFolders { fixed_drives_only: false, ..SystemFolders::of_this_pc() },
            machine: self.machine.clone(),
            user: self.user.clone(),
            data_root: self.data(),
            user_data: self.dir.path().join(r"Local\MinimalAD"),
            program: self.dir.path().join(r"download\MinimalAD.exe"),
            version: Version::new(2, 0, 0),
        }
    }

    /// What the C# version leaves on a PC.
    pub fn install_csharp(&self, app: &Path, version: &str) {
        let service = app.join("service");
        for folder in [service.join("signatures"), self.data().join("signatures")] {
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join("minimalad-base.hdb"), "old").unwrap();
        }
        std::fs::write(app.join("MinimalAD.exe"), "MZ old program").unwrap();
        for name in
            ["MinimalAD.Service.exe", "MinimalAD.Service.dll", "MinimalAD.Service.deps.json", "System.Management.dll"]
        {
            std::fs::write(service.join(name), "MZ old").unwrap();
        }
        std::fs::write(self.data().join("config.json"), r#"{"Language":"fr-FR"}"#).unwrap();

        let entry = self.machine.create(UNINSTALL_KEY).unwrap();
        entry.set_text("InstallLocation", &app.display().to_string()).unwrap();
        entry.set_text("DisplayVersion", version).unwrap();
        entry.set_dword("EstimatedSize", 4000).unwrap();
        let program = app.join("MinimalAD.exe");
        let run = self.machine.create(RUN_KEY).unwrap();
        run.set_text(RUN_VALUE, &format!("\"{}\" --minimized --old", program.display())).unwrap();
        let mut state = self.services.0.borrow_mut();
        state.config = Some(ServiceConfig {
            command: format!("\"{}\"", service.join("MinimalAD.Service.exe").display()),
            display_name: "Old".into(),
            description: "Old".into(),
            start_type: 2,
            account: "LocalSystem".into(),
            failure: FailureActions { reset_seconds: 86_400, actions: vec![(1, 5000)] },
        });
        state.running = true;
    }

    pub fn snapshot(&self) -> Snapshot {
        let root = self.dir.path();
        let state = self.services.0.borrow();
        Snapshot {
            files: files(root).into_iter().map(|n| (n.clone(), std::fs::read(root.join(&n)).unwrap())).collect(),
            folders: ["app", r"app\service", "ProgramData", r"ProgramData\MinimalAD\backup"]
                .iter()
                .map(|f| root.join(f).exists())
                .collect(),
            registry: [RUN_KEY, UNINSTALL_KEY].map(|key| {
                self.machine.values(key).map(|mut values| {
                    values.sort_by(|a, b| a.0.cmp(&b.0));
                    values
                })
            }),
            service: state.config.clone(),
            running: state.running,
        }
    }
}

impl Drop for Lab {
    fn drop(&mut self) {
        let _ = delete_tree(Hive::CurrentUser, &self.key);
    }
}
