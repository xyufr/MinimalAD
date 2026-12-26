//! Decides what a start of the program is for, and connects the user interface with the process that has
//! administrator rights.

use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle as StdHandle};
use std::path::Path;
use std::process::Command;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::Duration;

use minimalad_update::UpdateLock;
use minimalad_win32::process::{LaunchError, is_elevated, quote_argument, run_elevated};
use minimalad_win32::shell::known_folder;
use minimalad_win32::{OwnedHandle, wide};
use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::{ERROR_NO_DATA, ERROR_PIPE_CONNECTED, HANDLE};
use windows::Win32::Storage::FileSystem::{
    FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_SHARE_READ, PIPE_ACCESS_INBOUND, SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT,
};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
};
use windows::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject};
use windows::Win32::UI::Shell::FOLDERID_Windows;
use windows::core::{GUID, PCWSTR};

use crate::args::is_pipe_id;
use crate::system::{RUN_KEY, RUN_VALUE};
use crate::{
    CommandLine, Mode, Options, PROGRAM_NAME, ServiceState, SetupError, Step, System, UninstallReport, install,
    uninstall,
};

/// What `main` should do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// Show the user interface.
    Run,
    /// The same, but nothing is installed yet: offer to install, or to go on without.
    FirstRun,
    /// Pass the arguments to the elevated helper of the startup manager or of the clean-up.
    StartupSwitch,
    SystemCleanup,
    CheckService,
    /// Call [`execute`] and exit with its code.
    Execute,
    /// Show the setup or uninstall window, or with `--silent` only the administrator prompt.
    Elevate,
    /// Exit with code 5: administrator rights were expected and are missing.
    NotElevated,
}

/// What [`decide`] has to know about the PC.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Facts {
    /// The service is registered, or the program is installed without it.
    pub installed: bool,
    pub elevated: bool,
    /// Portable mode, or a data folder redirected by a test.
    pub redirected: bool,
}

impl Facts {
    /// Call it after [`crate::activate_portable`].
    pub fn of(system: &System) -> Self {
        Self {
            // When it cannot be asked, do not bother the user with an installation.
            installed: system.services.state().map_or(true, |s| s.is_some()) || system.installed().is_some(),
            elevated: is_elevated(),
            redirected: minimalad_core::paths::is_redirected(),
        }
    }
}

pub fn decide(line: &CommandLine, facts: Facts) -> Action {
    match line.mode {
        Mode::StartupSwitch => Action::StartupSwitch,
        Mode::SystemCleanup => Action::SystemCleanup,
        Mode::CheckService => Action::CheckService,
        Mode::Update if facts.elevated => Action::Execute,
        // Having the rights is no reason to skip the question whether the user wants it.
        Mode::Install | Mode::Uninstall if facts.elevated && (line.silent || line.helper) => Action::Execute,
        // Without this check a PC with UAC turned off would start one process after the other.
        Mode::Update => Action::NotElevated,
        Mode::Install | Mode::Uninstall if line.helper => Action::NotElevated,
        Mode::Install | Mode::Uninstall => Action::Elevate,
        Mode::Run => {
            let apart = line.no_auto_install || line.test_instance || facts.redirected;
            if facts.installed || apart { Action::Run } else { Action::FirstRun }
        }
    }
}

/// `--check-service`: the status in the words of the C# version, also written to `--status-file`.
pub fn check_service(system: &System, line: &CommandLine, has_service_program: bool) -> String {
    let state = system.services.state().ok().flatten();
    let word = |value: bool| if value { "True" } else { "False" };
    let text = format!(
        "MinimalAD.exe ready | EmbeddedServicePayload={} | ServiceInstalled={} | ServiceRunning={}",
        word(has_service_program),
        word(state.is_some()),
        word(state == Some(ServiceState::Running))
    );
    if let Some(path) = &line.status_file {
        let _ = std::fs::write(path, &text);
    }
    text
}

/// How [`execute`] ended.
#[derive(Debug)]
pub struct Outcome {
    pub mode: Mode,
    pub result: Result<(), SetupError>,
    /// After uninstalling: what could not be removed.
    pub removed: Removed,
}

/// The end of uninstalling.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Removed {
    /// What could not be removed, for the user to read.
    pub left: Vec<String>,
    /// The program was still running. Its file was moved to the Temp folder of Windows, which deletes it at the next
    /// restart.
    pub at_restart: bool,
}

impl Outcome {
    pub fn exit_code(&self) -> i32 {
        match &self.result {
            Ok(()) if self.removed.left.is_empty() => 0,
            Ok(()) => 1,
            Err(e) => e.exit_code(),
        }
    }
}

/// Held while files, registry and service are changed, also across users.
const SETUP_LOCK: &str = r"Global\MinimalAD.Setup";

/// Does the work of `--install`, `--uninstall` and `--update` in the process with administrator rights.
///
/// Shows nothing. Unless `line.silent` is set, the caller should show the outcome. After an update the program has
/// been started again already, the old one if the update failed.
pub fn execute(system: &System, line: &CommandLine, service_program: &[u8]) -> Outcome {
    // Before anything else and until the end: from now on nobody can exchange the file this program was started from.
    let own_file = OpenOptions::new().read(true).share_mode(FILE_SHARE_READ.0).open(&system.program);
    let mut progress = ProgressSender::connect(line.progress_pipe.as_deref());
    let cancel = AtomicBool::new(false);
    let mut removed = Removed::default();
    // Two at once would undo each other's steps. Windows releases it when this process ends.
    let lock = UpdateLock::acquire(SETUP_LOCK).map_err(|_| SetupError::Failed {
        step: Step::Check,
        message: "MinimalAD is being installed, updated or removed already.".into(),
        left_behind: Vec::new(),
    });
    let result = match line.mode {
        _ if !is_elevated() => Err(SetupError::NotElevated),
        // After an update that cannot start, the old program is started again below.
        Mode::Install | Mode::Uninstall if lock.is_err() => lock.map(drop),
        Mode::Uninstall => uninstall(system, line.install_dir.as_deref(), line.purge_data).map(|report| {
            drop(own_file); // It would keep the program from being moved.
            removed.at_restart = leave(system, &report);
            removed.left = report.left;
            progress.send(&Message::Removed(removed.clone()));
        }),
        Mode::Update => {
            wait_for_exit(line.wait_pid);
            let options = options_for_update(system, line);
            let result =
                lock.and_then(|_lock| install(system, &options, service_program, &mut |s| progress.step(s), &cancel));
            start_unelevated(&options.install_dir.join(PROGRAM_NAME));
            result.map(drop)
        }
        _ => {
            let options = Options::from_command_line(system, line);
            install(system, &options, service_program, &mut |s| progress.step(s), &cancel).map(drop)
        }
    };
    if let Err(e) = &result {
        progress.failed(e);
    }
    Outcome { mode: line.mode.clone(), result, removed }
}

/// Gets rid of the running program. Returns whether that takes until the next restart.
fn leave(system: &System, report: &UninstallReport) -> bool {
    // The window that asked for this runs from the same file for as long as the user reads the result. A running
    // program can be moved away but not deleted.
    if !report.delete_self {
        return false;
    }
    let moved = crate::uninstall::move_away(&system.program, &report.folder);
    if !moved {
        let _ = crate::schedule_self_delete(&system.program, &report.folder);
    }
    moved
}

impl Options {
    /// What the command line asks for. Without a folder it is the one of the existing installation, or the usual one.
    pub fn from_command_line(system: &System, line: &CommandLine) -> Self {
        let mut options = Self {
            install_service: !line.no_service,
            start_with_windows: !line.no_startup,
            expect_sha256: line.expect_sha256.clone(),
            ..Self::default()
        };
        if let Some(folder) = line.install_dir.clone().or_else(|| system.installed().map(|i| i.folder)) {
            options.install_dir = folder;
        }
        options
    }
}

/// An update keeps what was chosen when installing.
fn options_for_update(system: &System, line: &CommandLine) -> Options {
    let mut options = Options::from_command_line(system, line);
    if system.installed().is_some() {
        options.install_service = !matches!(system.services.state(), Ok(None));
        options.start_with_windows = system.machine.open(RUN_KEY).is_some_and(|k| k.value(RUN_VALUE).is_some());
    }
    options
}

/// Waits for the program that started the update, whose file is about to be replaced.
fn wait_for_exit(id: Option<u32>) {
    let Some(id) = id else { return };
    // SAFETY: the handle is owned right away. When the process is gone already, there is none.
    let process = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, id).ok().and_then(|h| OwnedHandle::new(h)) };
    if let Some(process) = process {
        // SAFETY: the handle is owned and has SYNCHRONIZE access.
        unsafe { WaitForSingleObject(process.raw(), 30_000) };
    }
}

/// Explorer starts the program with the user's normal rights instead of the ones of this process.
pub fn start_unelevated(program: &Path) {
    if let Some(windows) = known_folder(&FOLDERID_Windows).filter(|_| program.is_file()) {
        let _ = Command::new(windows.join("explorer.exe")).arg(program).spawn();
    }
}

#[derive(Serialize, Deserialize)]
enum Message {
    Step(Step),
    Failed(SetupError),
    /// Uninstalling is done.
    Removed(Removed),
}

fn pipe_path(id: &str) -> String {
    format!(r"\\.\pipe\MinimalAD.Setup.{id}")
}

/// Reports to the user interface. Nobody listening is fine.
struct ProgressSender(Option<File>);

impl ProgressSender {
    fn connect(id: Option<&str>) -> Self {
        let id = id.filter(|id| is_pipe_id(id));
        // The other side has fewer rights and must not be able to use the ones of this process.
        let flags = (SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION).0;
        Self(id.and_then(|id| OpenOptions::new().write(true).custom_flags(flags).open(pipe_path(id)).ok()))
    }

    fn send(&mut self, message: &Message) {
        if let (Some(pipe), Ok(mut line)) = (&mut self.0, serde_json::to_vec(message)) {
            line.push(b'\n');
            if pipe.write_all(&line).is_err() {
                self.0 = None;
            }
        }
    }

    fn step(&mut self, step: Step) {
        self.send(&Message::Step(step));
    }

    fn failed(&mut self, error: &SetupError) {
        self.send(&Message::Failed(error.clone()));
    }
}

/// The other end, read by a thread of its own.
struct ProgressReceiver {
    id: String,
    messages: Receiver<Message>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl ProgressReceiver {
    fn new() -> std::io::Result<Self> {
        let id = format!("{:032x}", GUID::new()?.to_u128());
        let name = wide(pipe_path(&id));
        // SAFETY: the name is null-terminated; the handle is owned by the file right away.
        let pipe = unsafe {
            let handle = CreateNamedPipeW(
                PCWSTR(name.as_ptr()),
                PIPE_ACCESS_INBOUND | FILE_FLAG_FIRST_PIPE_INSTANCE,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                1,
                0,
                65_536,
                0,
                None,
            );
            if handle.is_invalid() {
                return Err(std::io::Error::last_os_error());
            }
            File::from(StdHandle::from_raw_handle(handle.0))
        };
        let (sender, messages) = channel();
        let thread = std::thread::Builder::new().name("setup-progress".into()).spawn(move || {
            // SAFETY: the handle belongs to `pipe`, which outlives the call.
            let connected = unsafe { ConnectNamedPipe(HANDLE(pipe.as_raw_handle()), None) };
            // The other side may have connected already, or even be done. What it wrote can still be read then.
            let early = [ERROR_PIPE_CONNECTED.to_hresult(), ERROR_NO_DATA.to_hresult()];
            if connected.is_err_and(|e| !early.contains(&e.code())) {
                return;
            }
            // Nine steps and an error fit easily.
            for line in BufReader::new(pipe.take(256 * 1024)).lines() {
                let Ok(line) = line else { return };
                if let Ok(message) = serde_json::from_str(&line)
                    && sender.send(message).is_err()
                {
                    return;
                }
            }
        })?;
        Ok(Self { id, messages, thread: Some(thread) })
    }
}

impl Drop for ProgressReceiver {
    fn drop(&mut self) {
        // The thread still waits when the other process never connected. Connecting releases it.
        drop(OpenOptions::new().write(true).open(pipe_path(&self.id)));
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Runs `program` with administrator rights and waits for it. Blocks as long as that takes. Returns what a removal reported.
fn run_helper(program: &Path, arguments: &str, on_step: &mut dyn FnMut(Step)) -> Result<Removed, SetupError> {
    let failed = |message: String| SetupError::Failed { step: Step::Check, message, left_behind: Vec::new() };
    let receiver = ProgressReceiver::new().map_err(|e| failed(e.to_string()))?;
    let arguments = format!("{arguments} --helper --progress-pipe {}", receiver.id);
    let child = run_elevated(program, &arguments, false).map_err(|e| match e {
        LaunchError::Declined => SetupError::Declined,
        LaunchError::Failed(_) => failed(e.to_string()),
    })?;
    let (mut error, mut removed) = (None, None);
    let mut handle = |message| match message {
        Message::Step(step) => on_step(step),
        Message::Failed(e) => error = Some(e),
        Message::Removed(r) => removed = Some(r),
    };
    let code = loop {
        match receiver.messages.recv_timeout(Duration::from_millis(100)) {
            Ok(message) => handle(message),
            Err(RecvTimeoutError::Timeout) => {
                if let Some(code) = child.wait(0) {
                    break code;
                }
            }
            // It has nothing more to say and ends soon.
            Err(RecvTimeoutError::Disconnected) => {
                if let Some(code) = child.wait(1000) {
                    break code;
                }
            }
        }
    };
    while let Ok(message) = receiver.messages.try_recv() {
        handle(message);
    }
    match (code, error) {
        (_, Some(error)) => Err(error),
        (0, None) => Ok(removed.unwrap_or_default()),
        (_, None) if removed.is_some() => Ok(removed.unwrap_or_default()),
        (5, None) => Err(SetupError::NotElevated),
        (code, None) => Err(failed(format!("Setup ended with code {code}."))),
    }
}

/// Installs with administrator rights, which shows the UAC prompt. Call it on a worker thread; it blocks until the
/// installation is complete. `on_step` is called for each step that begins.
pub fn run_elevated_setup(options: &Options, on_step: &mut dyn FnMut(Step)) -> Result<(), SetupError> {
    run_helper(&own_program()?, &options.arguments(), on_step).map(drop)
}

/// The same for uninstalling. The helper shows nothing.
pub fn run_elevated_uninstall(line: &CommandLine) -> Result<Removed, SetupError> {
    run_helper(&own_program()?, &uninstall_arguments(line), &mut |_| {})
}

fn uninstall_arguments(line: &CommandLine) -> String {
    let mut arguments = String::from("--uninstall --silent");
    if let Some(folder) = &line.install_dir {
        arguments.push_str(&format!(" --install-dir {}", quote_argument(&folder.to_string_lossy())));
    }
    if line.purge_data {
        arguments.push_str(" --purge-data");
    }
    arguments
}

fn own_program() -> Result<std::path::PathBuf, SetupError> {
    std::env::current_exe().map_err(|e| SetupError::Failed {
        step: Step::Check,
        message: e.to_string(),
        left_behind: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::PathProblem;
    use crate::test_support::Lab;

    fn line(text: &[&str]) -> CommandLine {
        CommandLine::parse(&text.iter().map(|t| (*t).to_owned()).collect::<Vec<_>>())
    }

    #[test]
    fn decides_like_the_csharp_version() {
        let nothing = Facts::default();
        let installed = Facts { installed: true, ..nothing };
        let elevated = Facts { elevated: true, ..nothing };
        let redirected = Facts { redirected: true, ..nothing };
        let check = |text: &[&str], facts, action| assert_eq!(decide(&line(text), facts), action, "{text:?} {facts:?}");
        check(&[], nothing, Action::FirstRun);
        check(&["--minimized"], installed, Action::Run);
        check(&["--no-auto-install"], nothing, Action::Run);
        check(&["--test-instance"], nothing, Action::Run);
        check(&[], redirected, Action::Run);
        check(&["--check-service"], nothing, Action::CheckService);
        check(&["--startup-switch", "Task", "eA==", "off"], elevated, Action::StartupSwitch);
        check(&["--system-cleanup", "scan"], elevated, Action::SystemCleanup);
        for mode in ["--install", "--uninstall"] {
            check(&[mode], nothing, Action::Elevate);
            check(&[mode, "--helper"], nothing, Action::NotElevated);
            check(&[mode, "--helper"], elevated, Action::Execute);
            check(&[mode], elevated, Action::Elevate);
            check(&[mode, "--silent"], elevated, Action::Execute);
            check(&[mode, "--silent"], nothing, Action::Elevate);
        }
        check(&["--install-service-only"], nothing, Action::NotElevated);
        check(&["--install-service-only"], elevated, Action::Execute);
        check(&["--update", "--wait-pid", "1"], nothing, Action::NotElevated);
        check(&["--update", "--wait-pid", "1"], elevated, Action::Execute);
    }

    #[test]
    fn reports_the_service() {
        let lab = Lab::new();
        let file = lab.dir.path().join("status.txt");
        let line = line(&["--check-service", "--status-file", file.to_str().unwrap()]);
        let text = check_service(&lab.system(), &line, true);
        assert_eq!(
            text,
            "MinimalAD.exe ready | EmbeddedServicePayload=True | ServiceInstalled=False | ServiceRunning=False"
        );
        assert_eq!(std::fs::read_to_string(file).unwrap(), text);
        lab.install_csharp(&lab.dir.path().join("app"), "1.0.11");
        assert!(check_service(&lab.system(), &line, true).ends_with("ServiceInstalled=True | ServiceRunning=True"));
    }

    #[test]
    fn options_survive_the_command_line() {
        let lab = Lab::new();
        let options = Options {
            install_dir: r"C:\Program Files\My AD".into(),
            install_service: false,
            start_with_windows: false,
            expect_sha256: None,
        };
        assert_eq!(
            options.arguments(),
            "--install --silent --install-dir \"C:\\Program Files\\My AD\" --no-service --no-startup"
        );
        let parsed = line(&["--install", "--install-dir", r"C:\Program Files\My AD", "--no-service", "--no-startup"]);
        assert_eq!(Options::from_command_line(&lab.system(), &parsed), options);
        let uninstall = line(&["--uninstall", "--install-dir", r"C:\A b", "--purge-data", "--silent"]);
        assert_eq!(uninstall_arguments(&uninstall), "--uninstall --silent --install-dir \"C:\\A b\" --purge-data");
    }

    #[test]
    fn an_update_keeps_the_choices() {
        let lab = Lab::new();
        let app = lab.dir.path().join("app");
        let update = line(&["--update"]);
        assert_eq!(options_for_update(&lab.system(), &update), Options::default());
        lab.install_csharp(&app, "1.0.11");
        let options = options_for_update(&lab.system(), &update);
        assert!(options.install_service && options.start_with_windows);
        assert_eq!(options.install_dir, app);
        lab.services.0.borrow_mut().config = None;
        lab.machine.delete_value(RUN_KEY, RUN_VALUE).unwrap();
        let options = options_for_update(&lab.system(), &update);
        assert!(!options.install_service && !options.start_with_windows);
    }

    #[test]
    fn progress_crosses_the_pipe() {
        let receiver = ProgressReceiver::new().unwrap();
        let mut sender = ProgressSender::connect(Some(&receiver.id));
        sender.step(Step::CopyFiles);
        let error = SetupError::InvalidFolder(PathProblem::Link);
        sender.failed(&error);
        let removed = Removed { left: vec!["service: é".into()], at_restart: true };
        sender.send(&Message::Removed(removed.clone()));
        drop(sender);
        assert!(matches!(receiver.messages.recv(), Ok(Message::Step(Step::CopyFiles))));
        assert!(matches!(receiver.messages.recv(), Ok(Message::Failed(e)) if e == error));
        assert!(matches!(receiver.messages.recv(), Ok(Message::Removed(r)) if r == removed));
        assert!(receiver.messages.recv().is_err());
        drop(receiver);

        // Nobody connects, or nobody listens: neither may hang.
        drop(ProgressReceiver::new().unwrap());
        ProgressSender::connect(Some(&"0".repeat(32))).step(Step::Check);
        assert!(ProgressSender::connect(Some(r"..\x")).0.is_none());
    }

    #[test]
    fn execute_needs_administrator_rights() {
        if is_elevated() {
            return;
        }
        let lab = Lab::new();
        for mode in ["--install", "--uninstall", "--update"] {
            let outcome = execute(&lab.system(), &line(&[mode]), b"MZ");
            assert_eq!(outcome.exit_code(), 5);
        }
        assert_eq!(lab.services.0.borrow().calls, 0);
    }
}
