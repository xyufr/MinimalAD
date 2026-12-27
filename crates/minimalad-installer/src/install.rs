//! Installs or updates. Every step can be undone, so a failure leaves the PC as it was.

use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use minimalad_win32::process::quote_argument;
use minimalad_win32::wide;
use sha2::{Digest, Sha256};
use windows::Win32::Storage::FileSystem::{
    FILE_SHARE_READ, GetDiskFreeSpaceExW, MOVEFILE_DELAY_UNTIL_REBOOT, MoveFileExW,
};
use windows::core::PCWSTR;

use crate::system::{RUN_KEY, RUN_VALUE, UNINSTALL_KEY};
use crate::target::is_link;
use crate::{
    FailureActions, MigrationReport, PROGRAM_NAME, SERVICE_FOLDER, SERVICE_PROGRAM_NAME, ServiceConfig, ServiceState,
    SetupError, Step, System, check_target,
};

const DESCRIPTION: &str = "Lightweight antivirus service with real-time protection, on-demand scans and quarantine.";
/// Added to files that were replaced, until the installation is complete.
const OLD_SUFFIX: &str = ".minimalad-old";

/// The first signatures. Newer ones on the PC are never replaced.
const SIGNATURES: [(&str, &[u8]); 4] = [
    ("manifest.json", include_bytes!("../../../signatures/manifest.json")),
    ("minimalad-base.hdb", include_bytes!("../../../signatures/minimalad-base.hdb")),
    ("minimalad-base.hsb", include_bytes!("../../../signatures/minimalad-base.hsb")),
    ("minimalad-base.ndb", include_bytes!("../../../signatures/minimalad-base.ndb")),
];

/// Files of the C# version that the new one does not need. Only these names are removed.
const DOT_NET_SERVICE_FILES: [&str; 39] = [
    "Microsoft.Extensions.Configuration.Abstractions.dll",
    "Microsoft.Extensions.Configuration.Binder.dll",
    "Microsoft.Extensions.Configuration.CommandLine.dll",
    "Microsoft.Extensions.Configuration.dll",
    "Microsoft.Extensions.Configuration.EnvironmentVariables.dll",
    "Microsoft.Extensions.Configuration.FileExtensions.dll",
    "Microsoft.Extensions.Configuration.Json.dll",
    "Microsoft.Extensions.Configuration.UserSecrets.dll",
    "Microsoft.Extensions.DependencyInjection.Abstractions.dll",
    "Microsoft.Extensions.DependencyInjection.dll",
    "Microsoft.Extensions.Diagnostics.Abstractions.dll",
    "Microsoft.Extensions.Diagnostics.dll",
    "Microsoft.Extensions.FileProviders.Abstractions.dll",
    "Microsoft.Extensions.FileProviders.Physical.dll",
    "Microsoft.Extensions.FileSystemGlobbing.dll",
    "Microsoft.Extensions.Hosting.Abstractions.dll",
    "Microsoft.Extensions.Hosting.dll",
    "Microsoft.Extensions.Hosting.WindowsServices.dll",
    "Microsoft.Extensions.Logging.Abstractions.dll",
    "Microsoft.Extensions.Logging.Configuration.dll",
    "Microsoft.Extensions.Logging.Console.dll",
    "Microsoft.Extensions.Logging.Debug.dll",
    "Microsoft.Extensions.Logging.dll",
    "Microsoft.Extensions.Logging.EventLog.dll",
    "Microsoft.Extensions.Logging.EventSource.dll",
    "Microsoft.Extensions.Options.ConfigurationExtensions.dll",
    "Microsoft.Extensions.Options.dll",
    "Microsoft.Extensions.Primitives.dll",
    "MinimalAD.Core.dll",
    "MinimalAD.Core.pdb",
    "MinimalAD.Service.deps.json",
    "MinimalAD.Service.dll",
    "MinimalAD.Service.pdb",
    "MinimalAD.Service.runtimeconfig.json",
    "System.CodeDom.dll",
    "System.Diagnostics.EventLog.dll",
    "System.Diagnostics.EventLog.Messages.dll",
    "System.Management.dll",
    "System.ServiceProcess.ServiceController.dll",
];

/// The `ui` and `setup` folders of its developer installation.
const DOT_NET_UI_FILES: [&str; 8] = [
    "MinimalAD.Core.dll",
    "MinimalAD.Core.pdb",
    "MinimalAD.deps.json",
    "MinimalAD.dll",
    "MinimalAD.exe",
    "MinimalAD.pdb",
    "MinimalAD.runtimeconfig.json",
    "System.Management.dll",
];
const DOT_NET_SETUP_FILES: [&str; 9] = [
    "MinimalAD.Core.dll",
    "MinimalAD.Core.pdb",
    "MinimalAD.Setup.deps.json",
    "MinimalAD.Setup.dll",
    "MinimalAD.Setup.exe",
    "MinimalAD.Setup.pdb",
    "MinimalAD.Setup.runtimeconfig.json",
    "System.CodeDom.dll",
    "System.Management.dll",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Options {
    pub install_dir: PathBuf,
    /// Real-time protection for all users. Without it an existing service is removed.
    pub install_service: bool,
    pub start_with_windows: bool,
    /// The hash of this program, when the version that started the update knows it.
    pub expect_sha256: Option<String>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            install_dir: minimalad_core::paths::program_dir(),
            install_service: true,
            start_with_windows: true,
            expect_sha256: None,
        }
    }
}

impl Options {
    /// The command line for the elevated process.
    pub fn arguments(&self) -> String {
        let mut text =
            format!("--install --silent --install-dir {}", quote_argument(&self.install_dir.to_string_lossy()));
        for (set, argument) in [(!self.install_service, " --no-service"), (!self.start_with_windows, " --no-startup")] {
            if set {
                text.push_str(argument);
            }
        }
        text
    }
}

/// What installing will do. For the last page before the user confirms.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    pub folder: PathBuf,
    pub upgrade_from: Option<crate::Installed>,
    /// A service that is registered now and will be replaced or removed.
    pub existing_service: bool,
    pub bytes_needed: u64,
    pub bytes_free: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Report {
    pub folder: PathBuf,
    pub migration: MigrationReport,
    /// Old files that are still in use. Windows deletes them at the next restart.
    pub delayed: Vec<PathBuf>,
}

fn free_space(folder: &Path) -> Option<u64> {
    let existing = folder.ancestors().find(|a| a.is_dir())?;
    let (path, mut free) = (wide(existing), 0);
    // SAFETY: the path is null-terminated and `free` is a valid output.
    unsafe { GetDiskFreeSpaceExW(PCWSTR(path.as_ptr()), Some(&mut free), None, None) }.ok()?;
    Some(free)
}

/// Checks the options without changing anything. Works without administrator rights.
pub fn plan(system: &System, options: &Options, service_program: &[u8]) -> Result<Plan, SetupError> {
    let failed = |message: String| SetupError::Failed { step: Step::Check, message, left_behind: Vec::new() };
    let folder =
        check_target(&options.install_dir, &system.folders, system.security).map_err(SetupError::InvalidFolder)?;
    let upgrade_from = system.installed();
    if let Some(version) = upgrade_from.as_ref().and_then(|i| i.version).filter(|v| *v > system.version) {
        return Err(SetupError::NewerInstalled(version.to_string()));
    }
    if options.install_service && !service_program.starts_with(b"MZ") {
        return Err(failed("This build of MinimalAD does not contain the service.".into()));
    }
    let existing_service = system.services.state().map_err(|e| failed(e.message()))?.is_some();
    let program = std::fs::metadata(&system.program).map_err(|e| failed(e.to_string()))?.len();
    let bytes_needed = program + service_program.len() as u64 + 1024 * 1024;
    let bytes_free = free_space(&folder);
    if bytes_free.is_some_and(|free| free < bytes_needed) {
        return Err(failed("There is not enough free space on the drive.".into()));
    }
    Ok(Plan { folder, upgrade_from, existing_service, bytes_needed, bytes_free })
}

type Undo<'a> = Box<dyn FnOnce() -> Result<(), String> + 'a>;

/// What has to be undone when a later step fails, newest last.
#[derive(Default)]
struct Transaction<'a>(Vec<Undo<'a>>);

impl<'a> Transaction<'a> {
    fn on_failure(&mut self, undo: impl FnOnce() -> Result<(), String> + 'a) {
        self.0.push(Box::new(undo));
    }

    /// Goes on when one part fails, because the others matter just as much.
    fn roll_back(self) -> Vec<String> {
        self.0.into_iter().rev().filter_map(|undo| undo().err()).collect()
    }
}

fn text(e: impl std::fmt::Display) -> String {
    e.to_string()
}

fn at(path: &Path, e: std::io::Error) -> String {
    format!("{}: {e}", path.display())
}

fn sha256(mut read: impl Read) -> std::io::Result<String> {
    let mut hash = Sha256::new();
    let mut buffer = vec![0u8; 65_536];
    loop {
        match read.read(&mut buffer)? {
            0 => break,
            count => hash.update(&buffer[..count]),
        }
    }
    Ok(hash.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// Installs, or updates what is installed. Needs administrator rights when `system` is the real one.
///
/// `cancel` is looked at between the steps. Cancelling puts everything back, like a failure.
pub fn install(
    system: &System,
    options: &Options,
    service_program: &[u8],
    progress: &mut dyn FnMut(Step),
    cancel: &AtomicBool,
) -> Result<Report, SetupError> {
    progress(Step::Check);
    // Opened first and kept open: nobody can exchange the file while it waits to be copied.
    let source = OpenOptions::new().read(true).share_mode(FILE_SHARE_READ.0).open(&system.program);
    let check = |message| SetupError::Failed { step: Step::Check, message, left_behind: Vec::new() };
    let mut source = source.map_err(|e| check(at(&system.program, e)))?;
    let mut program = Vec::new();
    source.read_to_end(&mut program).map_err(|e| check(at(&system.program, e)))?;
    let program_hash = sha256(&program[..]).map_err(|e| check(text(e)))?;
    if options.expect_sha256.as_ref().is_some_and(|expected| !expected.eq_ignore_ascii_case(&program_hash)) {
        return Err(check("The program was changed after it was checked. Download it again.".into()));
    }
    let plan = plan(system, options, service_program)?;

    let mut undo = Transaction::default();
    let mut current = Step::Check;
    let mut run = Run { system, options, folder: plan.folder.clone(), old_files: Vec::new() };
    let result = {
        let mut enter = |step: Step| {
            if cancel.load(Ordering::Relaxed) {
                return Err(None);
            }
            current = step;
            progress(step);
            Ok(())
        };
        run.steps(&mut undo, &mut enter, &program, service_program)
    };
    match result {
        Ok(migration) => {
            progress(Step::CleanUp);
            // The program and the service are in different hives. Without this, the installation is still complete.
            for key in [RUN_KEY, r"SYSTEM\CurrentControlSet\Services"] {
                if let Some(key) = system.machine.open(key) {
                    let _ = key.flush();
                }
            }
            let delayed = run.clean_up();
            drop(source);
            Ok(Report { folder: plan.folder, migration, delayed })
        }
        Err(message) => {
            let left_behind = undo.roll_back();
            Err(match message {
                None if left_behind.is_empty() => SetupError::Cancelled,
                None => SetupError::Failed { step: current, message: "Setup was cancelled.".into(), left_behind },
                Some(message) => SetupError::Failed { step: current, message, left_behind },
            })
        }
    }
}

struct Run<'a> {
    system: &'a System<'a>,
    options: &'a Options,
    folder: PathBuf,
    /// Renamed originals, deleted at the end.
    old_files: Vec<PathBuf>,
}

/// `None` means cancelled.
type StepResult<T> = Result<T, Option<String>>;

impl<'a> Run<'a> {
    fn steps(
        &mut self,
        undo: &mut Transaction<'a>,
        enter: &mut dyn FnMut(Step) -> StepResult<()>,
        program: &[u8],
        service_program: &[u8],
    ) -> StepResult<MigrationReport> {
        let system = self.system;
        let service_folder = self.folder.join(SERVICE_FOLDER);
        let service_path = service_folder.join(SERVICE_PROGRAM_NAME);

        enter(Step::StopService)?;
        let old_service = system.services.config().map_err(|e| Some(e.message()))?;
        if system.services.state().map_err(|e| Some(e.message()))?.is_some_and(|s| s != ServiceState::Stopped) {
            undo.on_failure(move || system.services.start().map_err(|e| format!("service start: {}", e.message())));
            system.services.stop().map_err(|e| Some(e.message()))?;
        }

        enter(Step::CopyFiles)?;
        self.create_folder(undo, &self.folder.clone())?;
        if self.options.install_service {
            self.create_folder(undo, &service_folder)?;
            self.place(undo, &service_path, service_program)?;
            // Judged again now that it exists. Its permissions decide who controls a program that runs as SYSTEM.
            if !system.security.only_admins_can_write(&service_folder).map_err(|e| Some(text(e)))? {
                return Err(Some(crate::PathProblem::UserWritable.to_string()));
            }
        }
        let program_path = self.folder.join(PROGRAM_NAME);
        if !same_file(&system.program, &program_path) {
            self.place(undo, &program_path, program)?;
        }

        enter(Step::MigrateSettings)?;
        let migration = crate::migrate(&system.data_root, minimalad_core::time::Ticks::now()).map_err(Some)?;
        if let Some(backup) = migration.backup.clone() {
            // The old version goes on using its data, so the next attempt needs a new backup.
            undo.on_failure(move || crate::migrate::undo(&system.data_root, &backup));
        }

        enter(Step::Signatures)?;
        self.seed_signatures(undo)?;

        enter(Step::RegisterService)?;
        if self.options.install_service {
            let config = ServiceConfig {
                // In quotes, or Windows would also try C:\Program.exe.
                command: format!("\"{}\"", service_path.display()),
                display_name: minimalad_core::SERVICE_DISPLAY_NAME.into(),
                description: DESCRIPTION.into(),
                start_type: 2,
                account: "LocalSystem".into(),
                failure: FailureActions { reset_seconds: 86_400, actions: vec![(1, 5000), (1, 15_000), (0, 0)] },
            };
            match old_service {
                Some(old) => {
                    undo.on_failure(move || {
                        system.services.change(&old).map_err(|e| format!("service settings: {}", e.message()))
                    });
                    system.services.change(&config)
                }
                None => {
                    undo.on_failure(move || system.services.delete().map_err(|e| format!("service: {}", e.message())));
                    system.services.create(&config)
                }
            }
            .map_err(|e| Some(format!("The service cannot be registered: {}", e.message())))?;
            enter(Step::StartService)?;
            undo.on_failure(move || system.services.stop().map_err(|e| format!("service stop: {}", e.message())));
            system.services.start().map_err(|e| Some(format!("The service cannot be started: {}", e.message())))?;
        } else if let Some(old) = old_service {
            system.services.delete().map_err(|e| Some(e.message()))?;
            undo.on_failure(move || system.services.create(&old).map_err(|e| format!("service: {}", e.message())));
        }

        enter(Step::Register)?;
        self.register(undo, &program_path)?;
        Ok(migration)
    }

    /// Creates a folder with the permissions of its parent. Undoing removes only what was created and is empty.
    fn create_folder(&self, undo: &mut Transaction<'a>, folder: &Path) -> StepResult<()> {
        let missing: Vec<PathBuf> = folder.ancestors().take_while(|a| !a.exists()).map(Path::to_path_buf).collect();
        for path in missing.into_iter().rev() {
            std::fs::create_dir(&path).map_err(|e| Some(at(&path, e)))?;
            undo.on_failure(move || std::fs::remove_dir(&path).map_err(|e| at(&path, e)));
        }
        if is_link(folder).map_err(|e| Some(at(folder, e)))? {
            return Err(Some(crate::PathProblem::Link.to_string()));
        }
        Ok(())
    }

    /// Puts a file in place. An existing one is renamed first, which also works while it is running.
    fn place(&mut self, undo: &mut Transaction<'a>, path: &Path, content: &[u8]) -> StepResult<()> {
        if let Some(old) = set_aside(path).map_err(|e| Some(at(path, e)))? {
            self.old_files.push(old.clone());
            let path = path.to_path_buf();
            undo.on_failure(move || std::fs::rename(&old, &path).map_err(|e| at(&path, e)));
        }
        let written = path.to_path_buf();
        undo.on_failure(move || match std::fs::remove_file(&written) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(at(&written, e)),
            _ => Ok(()),
        });
        let write = || -> std::io::Result<bool> {
            // `create_new` never follows a link that somebody placed there.
            let mut file = OpenOptions::new().write(true).create_new(true).open(path)?;
            file.write_all(content)?;
            file.sync_all()?;
            drop(file);
            Ok(sha256(File::open(path)?)? == sha256(content)?)
        };
        match write() {
            Ok(true) => Ok(()),
            Ok(false) => Err(Some(format!("{}: the copy differs from the original.", path.display()))),
            Err(e) => Err(Some(at(path, e))),
        }
    }

    fn seed_signatures(&self, undo: &mut Transaction<'a>) -> StepResult<()> {
        let folder = minimalad_core::paths::signatures_dir(&self.system.data_root);
        // Everybody may create things in ProgramData, so a link could point anywhere.
        self.create_folder(undo, &self.system.data_root)?;
        self.create_folder(undo, &folder)?;
        for (name, content) in SIGNATURES {
            let path = folder.join(name);
            match OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(mut file) => {
                    let created = path.clone();
                    undo.on_failure(move || std::fs::remove_file(&created).map_err(|e| at(&created, e)));
                    file.write_all(content).map_err(|e| Some(at(&path, e)))?;
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(Some(at(&path, e))),
            }
        }
        Ok(())
    }

    fn register(&self, undo: &mut Transaction<'a>, program: &Path) -> StepResult<()> {
        let machine: &'a crate::RegistryRoot = &self.system.machine;
        let failed = |e: windows::core::Error| Some(format!("Registry: {}", e.message()));
        let quoted = format!("\"{}\"", program.display());

        let run_before = machine.open(RUN_KEY).and_then(|k| k.value(RUN_VALUE));
        undo.on_failure(move || {
            match run_before {
                Some(value) => machine.create(RUN_KEY).and_then(|k| k.set(RUN_VALUE, &value)),
                None => machine.delete_value(RUN_KEY, RUN_VALUE),
            }
            .map_err(|e| format!("start with Windows: {}", e.message()))
        });
        if self.options.start_with_windows {
            let key = machine.create(RUN_KEY).map_err(failed)?;
            key.set_text(RUN_VALUE, &format!("{quoted} --minimized")).map_err(failed)?;
        } else {
            machine.delete_value(RUN_KEY, RUN_VALUE).map_err(failed)?;
        }

        let entry_before = machine.values(UNINSTALL_KEY);
        undo.on_failure(move || {
            let restore = || -> windows::core::Result<()> {
                machine.delete_tree(UNINSTALL_KEY)?;
                let Some(values) = entry_before else { return Ok(()) };
                let key = machine.create(UNINSTALL_KEY)?;
                values.iter().try_for_each(|(name, value)| key.set(name, value))
            };
            restore().map_err(|e| format!("list of installed apps: {}", e.message()))
        });
        let folder = self.folder.display().to_string();
        let uninstall = format!("{quoted} --uninstall --install-dir \"{folder}\"");
        let key = machine.create(UNINSTALL_KEY).map_err(failed)?;
        for (name, value) in [
            ("DisplayName", "MinimalAD Lightweight Antivirus"),
            ("DisplayVersion", &self.system.version.to_string()),
            ("Publisher", "MinimalAD Project"),
            ("InstallLocation", &folder),
            ("DisplayIcon", &program.display().to_string()),
            ("UninstallString", &uninstall),
            ("QuietUninstallString", &format!("{uninstall} --silent")),
        ] {
            key.set_text(name, value).map_err(failed)?;
        }
        let kilobytes = u32::try_from(self.installed_size() / 1024).unwrap_or(u32::MAX).max(1);
        for (name, value) in [("EstimatedSize", kilobytes), ("NoModify", 1), ("NoRepair", 1)] {
            key.set_dword(name, value).map_err(failed)?;
        }
        Ok(())
    }

    fn installed_size(&self) -> u64 {
        [self.folder.join(PROGRAM_NAME), self.folder.join(SERVICE_FOLDER).join(SERVICE_PROGRAM_NAME)]
            .iter()
            .filter_map(|p| std::fs::metadata(p).ok())
            .map(|m| m.len())
            .sum()
    }

    /// The installation is complete, so nothing here can make it fail. Returns files that are still in use.
    fn clean_up(&self) -> Vec<PathBuf> {
        if !self.old_files.is_empty() {
            // The previous user interface would otherwise keep running, and keep the new one from starting.
            // The service was stopped before its file was replaced, so the one that runs now is the new one.
            self.system.processes.close(&self.folder, self.options.install_service);
        }
        let service = self.folder.join(SERVICE_FOLDER);
        for name in DOT_NET_SERVICE_FILES {
            let _ = std::fs::remove_file(service.join(name));
        }
        if !self.options.install_service {
            let _ = std::fs::remove_file(service.join(SERVICE_PROGRAM_NAME));
        }
        remove_signature_copies(&service);
        for (folder, names) in [("ui", &DOT_NET_UI_FILES[..]), ("setup", &DOT_NET_SETUP_FILES[..])] {
            let folder = self.folder.join(folder);
            if is_link(&folder).unwrap_or(true) {
                continue;
            }
            for name in names {
                let _ = std::fs::remove_file(folder.join(name));
            }
            remove_signature_copies(&folder);
            let _ = std::fs::remove_dir(&folder); // Only when empty.
        }
        if !self.options.install_service {
            let _ = std::fs::remove_dir(&service);
        }
        let mut delayed = Vec::new();
        for old in &self.old_files {
            if std::fs::remove_file(old).is_err() && old.exists() {
                delete_at_restart(old);
                delayed.push(old.clone());
            }
        }
        delayed
    }
}

/// The C# version kept a second copy of the first signatures next to its programs.
fn remove_signature_copies(folder: &Path) {
    let signatures = folder.join("signatures");
    if is_link(&signatures).unwrap_or(true) {
        return;
    }
    for (name, _) in SIGNATURES {
        let _ = std::fs::remove_file(signatures.join(name));
    }
    let _ = std::fs::remove_dir(&signatures);
}

pub(crate) fn delete_at_restart(path: &Path) {
    let path = wide(path);
    // Only for renamed files. Were it the program itself, the next restart would delete a new installation.
    // SAFETY: the path is null-terminated.
    let _ = unsafe { MoveFileExW(PCWSTR(path.as_ptr()), PCWSTR::null(), MOVEFILE_DELAY_UNTIL_REBOOT) };
}

fn same_file(a: &Path, b: &Path) -> bool {
    matches!((std::fs::canonicalize(a), std::fs::canonicalize(b)), (Ok(a), Ok(b)) if a == b)
}

/// Renames an existing file and returns its new name. Names left by an interrupted setup are cleared or skipped.
fn set_aside(path: &Path) -> std::io::Result<Option<PathBuf>> {
    let name = |number: u32| {
        let mut name = path.as_os_str().to_owned();
        name.push(if number == 0 { OLD_SUFFIX.to_owned() } else { format!("{OLD_SUFFIX}{number}") });
        PathBuf::from(name)
    };
    if std::fs::symlink_metadata(path).is_err() {
        // A setup that was cut off in between left the only copy under the other name.
        if std::fs::symlink_metadata(name(0)).is_err() {
            return Ok(None);
        }
        std::fs::rename(name(0), path)?;
    }
    for number in 0..20 {
        let old = name(number);
        let _ = std::fs::remove_file(&old);
        // Still there when it is in use.
        if std::fs::symlink_metadata(&old).is_err() {
            std::fs::rename(path, &old)?;
            return Ok(Some(old));
        }
    }
    Err(std::io::Error::other("Too many old versions are still in use. Restart Windows and try again."))
}

pub(crate) fn is_set_aside(name: &str) -> bool {
    [PROGRAM_NAME, SERVICE_PROGRAM_NAME].iter().any(|n| name.starts_with(&format!("{n}{OLD_SUFFIX}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{Lab, SERVICE_BYTES};
    use crate::{Edition, PathProblem};

    fn options(lab: &Lab) -> Options {
        Options { install_dir: lab.dir.path().join("app"), ..Options::default() }
    }

    fn run(lab: &Lab, options: &Options) -> Result<Report, SetupError> {
        install(&lab.system(), options, SERVICE_BYTES, &mut |_| {}, &AtomicBool::new(false))
    }

    /// Only reads. The other tests replace everything that `System::of_this_pc` stands for.
    #[test]
    fn plans_on_this_pc() {
        let system = System::of_this_pc().unwrap();
        match plan(&system, &Options::default(), SERVICE_BYTES) {
            Ok(plan) => {
                assert_eq!(plan.folder, minimalad_core::paths::program_dir());
                assert!(plan.bytes_free.unwrap() > plan.bytes_needed);
            }
            Err(e) => assert!(matches!(e, SetupError::NewerInstalled(_)), "{e:?}"),
        }
    }

    #[test]
    fn installs_on_a_clean_pc() {
        let lab = Lab::new();
        let options = options(&lab);
        let mut steps = Vec::new();
        let report =
            install(&lab.system(), &options, SERVICE_BYTES, &mut |s| steps.push(s), &AtomicBool::new(false)).unwrap();
        assert_eq!(steps, Step::ALL);
        let app = &report.folder;
        assert_eq!(std::fs::read(app.join(PROGRAM_NAME)).unwrap(), b"MZ new program");
        assert_eq!(std::fs::read(app.join(r"service\MinimalAD.Service.exe")).unwrap(), SERVICE_BYTES);
        for (name, content) in SIGNATURES {
            assert_eq!(std::fs::read(lab.data().join("signatures").join(name)).unwrap(), content);
        }

        let service = lab.services.0.borrow();
        let config = service.config.as_ref().unwrap();
        assert_eq!(config.command, format!("\"{}\"", app.join(r"service\MinimalAD.Service.exe").display()));
        assert_eq!((config.start_type, config.account.as_str()), (2, "LocalSystem"));
        assert_eq!(config.failure.actions, [(1, 5000), (1, 15_000), (0, 0)]);
        assert!(service.running);
        drop(service);

        let machine = &lab.machine;
        let program = app.join(PROGRAM_NAME).display().to_string();
        let run = machine.open(RUN_KEY).unwrap().text(RUN_VALUE);
        assert_eq!(run.unwrap(), format!("\"{program}\" --minimized"));
        let entry = machine.open(UNINSTALL_KEY).unwrap();
        assert_eq!(entry.text("DisplayVersion").as_deref(), Some("2.0.0"));
        let uninstall = format!("\"{program}\" --uninstall --install-dir \"{}\"", app.display());
        assert_eq!(entry.text("UninstallString"), Some(uninstall));
        assert_eq!(entry.dword("NoModify"), Some(1));
        assert!(entry.dword("EstimatedSize").unwrap() >= 1);
        assert_eq!(lab.system().installed().unwrap().edition, Edition::Rust);
        assert!(!report.migration.migrated, "there was nothing to migrate");

        // A second time in the same place is a repair and works as well.
        assert!(super::install(&lab.system(), &options, SERVICE_BYTES, &mut |_| {}, &AtomicBool::new(false)).is_ok());
    }

    #[test]
    fn updates_the_csharp_version_in_place() {
        let lab = Lab::new();
        let app = lab.dir.path().join("app");
        lab.install_csharp(&app, "1.0.11");
        std::fs::write(app.join(r"service\notes.txt"), "mine").unwrap();
        std::fs::write(lab.data().join(r"signatures\minimalad-base.hdb"), "newer").unwrap();
        let config = std::fs::read(lab.data().join("config.json")).unwrap();

        let report = run(&lab, &options(&lab)).unwrap();
        let left: Vec<String> = crate::test_support::files(&app);
        assert_eq!(left, ["MinimalAD.exe", r"service\MinimalAD.Service.exe", r"service\notes.txt"]);
        assert_eq!(std::fs::read(app.join(PROGRAM_NAME)).unwrap(), b"MZ new program");
        assert!(report.migration.migrated && report.migration.backup.is_some());
        assert_eq!(std::fs::read(lab.data().join("config.json")).unwrap(), config);
        assert_eq!(std::fs::read(lab.data().join(r"signatures\minimalad-base.hdb")).unwrap(), b"newer");
        assert!(lab.services.0.borrow().running);
        assert!(!lab.services.0.borrow().log.contains(&"delete"), "changed in place");
        assert_eq!(lab.closed.0.borrow().as_slice(), [(app, true)], "the new service goes on running");
    }

    /// Fails at every service call and every step in turn, and compares everything with the state before.
    #[test]
    fn any_failure_puts_everything_back() {
        for with_old_version in [false, true] {
            let mut failures = 0;
            for call in 0..20 {
                let lab = Lab::new();
                let app = lab.dir.path().join("app");
                if with_old_version {
                    lab.install_csharp(&app, "1.0.11");
                }
                let before = lab.snapshot();
                lab.services.0.borrow_mut().fail_at = Some(call);
                match run(&lab, &options(&lab)) {
                    Ok(_) => break, // More than there are calls.
                    Err(SetupError::Failed { left_behind, .. }) => {
                        assert!(left_behind.is_empty(), "call {call}: {left_behind:?}");
                    }
                    Err(e) => panic!("{e}"),
                }
                failures += 1;
                assert_eq!(before, lab.snapshot(), "call {call}, old version: {with_old_version}");
            }
            assert!(failures >= 4, "{failures}");
        }
    }

    #[test]
    fn cancelling_puts_everything_back() {
        for stop_at in [Step::StopService, Step::CopyFiles, Step::RegisterService, Step::StartService] {
            let lab = Lab::new();
            lab.install_csharp(&lab.dir.path().join("app"), "1.0.11");
            let before = lab.snapshot();
            let cancel = AtomicBool::new(false);
            let mut progress = |step| {
                if step == stop_at {
                    cancel.store(true, Ordering::Relaxed);
                }
            };
            let result = install(&lab.system(), &options(&lab), SERVICE_BYTES, &mut progress, &cancel);
            assert_eq!(result, Err(SetupError::Cancelled));
            assert_eq!(before, lab.snapshot(), "{stop_at:?}");
        }
    }

    #[test]
    fn a_registry_failure_puts_everything_back() {
        let lab = Lab::new();
        let app = lab.dir.path().join("app");
        lab.install_csharp(&app, "1.0.11");
        let before = lab.snapshot();
        let mut system = lab.system();
        // A key path that Windows refuses.
        system.machine.prefix = format!("{}{}\\", lab.machine.prefix, "x".repeat(300));
        let result = install(&system, &options(&lab), SERVICE_BYTES, &mut |_| {}, &AtomicBool::new(false));
        assert!(matches!(result, Err(SetupError::Failed { step: Step::Register, .. })), "{result:?}");
        assert_eq!(before, lab.snapshot());
    }

    #[test]
    fn refuses_before_changing_anything() {
        let lab = Lab::new();
        let good = options(&lab);
        let before = lab.snapshot();
        let failed = |options: &Options, service: &[u8]| {
            install(&lab.system(), options, service, &mut |_| {}, &AtomicBool::new(false)).unwrap_err()
        };
        let root = Options { install_dir: r"C:\".into(), ..good.clone() };
        assert_eq!(failed(&root, SERVICE_BYTES), SetupError::InvalidFolder(PathProblem::DriveRoot));
        assert!(matches!(failed(&good, b""), SetupError::Failed { step: Step::Check, .. }));
        let changed = Options { expect_sha256: Some("0".repeat(64)), ..good.clone() };
        assert!(matches!(failed(&changed, SERVICE_BYTES), SetupError::Failed { step: Step::Check, .. }));
        assert_eq!(before, lab.snapshot());

        lab.install_csharp(&lab.dir.path().join("app"), "2.0.1");
        assert_eq!(failed(&good, SERVICE_BYTES), SetupError::NewerInstalled("2.0.1".into()));
    }

    #[test]
    fn checks_the_hash_that_was_approved() {
        let lab = Lab::new();
        let hash = sha256(&b"MZ new program"[..]).unwrap();
        let options = Options { expect_sha256: Some(hash.to_uppercase()), ..options(&lab) };
        assert!(run(&lab, &options).is_ok());
    }

    #[test]
    fn follows_the_choices() {
        let lab = Lab::new();
        let app = lab.dir.path().join("app");
        lab.install_csharp(&app, "1.0.11");
        let options = Options { install_service: false, start_with_windows: false, ..options(&lab) };
        run(&lab, &options).unwrap();
        assert!(lab.services.0.borrow().config.is_none());
        assert!(!app.join("service").exists());
        assert!(lab.machine.open(RUN_KEY).unwrap().text(RUN_VALUE).is_none());
        assert!(options.arguments().ends_with(" --no-service --no-startup"));
    }

    #[test]
    fn replaces_a_program_that_is_running() {
        let lab = Lab::new();
        let app = lab.dir.path().join("app");
        lab.install_csharp(&app, "1.0.11");
        let system = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32");
        let program = app.join(PROGRAM_NAME);
        std::fs::copy(system.join("PING.EXE"), &program).unwrap();
        let mut running = std::process::Command::new(&program)
            .args(["-n", "30", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        // Without `delete_at_restart` having rights, the old file simply stays.
        let report = run(&lab, &options(&lab));
        running.kill().unwrap();
        running.wait().unwrap();
        assert_eq!(report.unwrap().delayed.len(), 1);
        assert_eq!(std::fs::read(&program).unwrap(), b"MZ new program");
        // The next installation removes the leftover.
        assert!(run(&lab, &options(&lab)).unwrap().delayed.is_empty());
        assert_eq!(crate::test_support::files(&app), ["MinimalAD.exe", r"service\MinimalAD.Service.exe"]);
    }

    #[test]
    fn recovers_from_an_interrupted_setup() {
        let lab = Lab::new();
        let path = lab.dir.path().join("a.exe");
        let old = lab.dir.path().join(format!("a.exe{OLD_SUFFIX}"));
        assert_eq!(set_aside(&path).unwrap(), None);
        std::fs::write(&old, "only copy").unwrap();
        assert_eq!(set_aside(&path).unwrap(), Some(old.clone()));
        assert_eq!(std::fs::read_to_string(&old).unwrap(), "only copy");
        std::fs::write(&path, "newer").unwrap();
        set_aside(&path).unwrap();
        assert_eq!(std::fs::read_to_string(&old).unwrap(), "newer");
    }

    #[test]
    fn a_link_in_the_data_folder_stops_it() {
        let lab = Lab::new();
        let elsewhere = lab.dir.path().join("elsewhere");
        std::fs::create_dir(&elsewhere).unwrap();
        std::fs::create_dir_all(lab.data()).unwrap();
        crate::test_support::junction(&lab.data().join("signatures"), &elsewhere);
        assert!(run(&lab, &options(&lab)).is_err());
        assert_eq!(std::fs::read_dir(&elsewhere).unwrap().count(), 0);
        assert!(!lab.dir.path().join("app").exists());
    }
}
