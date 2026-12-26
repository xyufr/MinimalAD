//! The service side of the pipe.
//!
//! The service has all rights and its clients do not, so every request is checked:
//! - The pipe only lets signed-in users of this PC in: no network, no other services, no sandboxed apps.
//! - Files and folders named by a client are opened with the rights of that client (see `minimalad_antivirus::access`).
//! - What concerns the whole PC needs an administrator account. A window without elevation is enough, as before:
//!
//! | Action | Who |
//! |---|---|
//! | `GetTelemetry`, `GetConfig`, `ListQuarantine`, `InspectWsc` | every signed-in user |
//! | `GetDefenderOptimizationState` | every signed-in user; exclusions only for administrator accounts |
//! | `ScanFile`, `ScanDirectory` | every signed-in user, for files that user can read |
//! | `UpdateSignatures`, `ClearScanCache` | every signed-in user; they only use what an administrator configured |
//! | `SaveConfig` | administrator accounts; everyone for the language and the performance monitor, which protect nothing |
//! | `ToggleRealTime`, `ImportSignatureFile`, `RestoreQuarantine`, `DeleteQuarantine` | administrator accounts |

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use minimalad_antivirus::access::{self, Caller, Descriptor, SID_ADMINISTRATORS, SID_SYSTEM};
use minimalad_antivirus::{AntivirusRuntime, defender, wsc};
use minimalad_core::config::MinimalAdConfig;
use minimalad_win32::{OwnedHandle, wide};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::Security::{RevertToSelf, SECURITY_ATTRIBUTES};
use windows::Win32::Storage::FileSystem::{
    FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, FILE_FLAGS_AND_ATTRIBUTES, PIPE_ACCESS_DUPLEX,
};
use windows::Win32::System::Pipes::*;
use windows::Win32::System::Threading::SetEvent;
use windows::core::PCWSTR;

use crate::pipe::{Limits, Pipe, PipeError, new_event};
use crate::protocol::{IpcRequest, IpcResponse};

/// Clients served at the same time. Others wait.
const MAX_CLIENTS: usize = 8;
/// Of those, how many may scan, so that scans never keep a window from showing the state.
const MAX_SCANS: usize = 4;
const REQUEST_LIMIT: usize = 1024 * 1024;
const REQUEST_TIME: Duration = Duration::from_secs(5);
const ANSWER_TIME: Duration = Duration::from_secs(30);
const RETRY: Duration = Duration::from_secs(5);
const STACK: usize = 512 * 1024;

pub const DENIED: &str = "Only an administrator account can do this.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LogLevel {
    Information,
    Warning,
}

pub type Log = Arc<dyn Fn(LogLevel, &str) + Send + Sync>;

struct Shared {
    runtime: Arc<AntivirusRuntime>,
    log: Log,
    name: String,
    stop: OwnedHandle,
    /// Cancel flags of the clients being served.
    clients: Mutex<Vec<Arc<AtomicBool>>>,
    client_left: Condvar,
    stopping: AtomicBool,
    scans: AtomicUsize,
    /// One change of settings at a time.
    settings: Mutex<()>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// Serves clients until it is stopped or dropped.
pub struct Server {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl Server {
    /// `name` is usually [`pipe_name`](crate::protocol::pipe_name).
    pub fn start(runtime: Arc<AntivirusRuntime>, name: String, log: Log) -> std::io::Result<Self> {
        let shared = Arc::new(Shared {
            runtime,
            log,
            name,
            stop: new_event().map_err(std::io::Error::other)?,
            clients: Mutex::default(),
            client_left: Condvar::new(),
            stopping: AtomicBool::new(false),
            scans: AtomicUsize::new(0),
            settings: Mutex::new(()),
        });
        let for_thread = shared.clone();
        let thread =
            std::thread::Builder::new().name("pipe".into()).stack_size(STACK).spawn(move || accept(&for_thread))?;
        Ok(Self { shared, thread: Some(thread) })
    }

    /// Cancels running scans, waits up to ten seconds for clients, and closes the pipe.
    pub fn stop(&mut self) {
        let Some(thread) = self.thread.take() else { return };
        self.shared.stopping.store(true, Ordering::Relaxed);
        // SAFETY: the event is owned by `shared`.
        let _ = unsafe { SetEvent(self.shared.stop.raw()) };
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut clients = lock(&self.shared.clients);
        clients.iter().for_each(|cancel| cancel.store(true, Ordering::Relaxed));
        self.shared.client_left.notify_all();
        while !clients.is_empty() {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            clients = self.shared.client_left.wait_timeout(clients, left).unwrap_or_else(|e| e.into_inner()).0;
        }
        drop(clients);
        let _ = thread.join();
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Who may open the pipe. `0x12019b` is reading and writing without the right to create another instance, which
/// would allow taking the place of the service.
fn pipe_sddl() -> String {
    const CLIENT: &str = "0x12019b";
    let own = access::own_sid();
    let mut sddl = format!("D:P(D;;GA;;;NU)(A;;GA;;;{SID_SYSTEM})(A;;GA;;;{SID_ADMINISTRATORS})(A;;{CLIENT};;;IU)");
    if own != SID_SYSTEM {
        // Tests and `--console` run without administrator rights, and the creator needs them on its own pipe.
        sddl.push_str(&format!("(A;;GA;;;{own})"));
    }
    sddl
}

/// `first` fails when the name is already in use, by another service or by a program that wants to pose as one.
fn create_instance(name: &str, first: bool) -> std::io::Result<Pipe> {
    let descriptor = Descriptor::parse(&pipe_sddl())?;
    let attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor.raw().0,
        bInheritHandle: false.into(),
    };
    let first = if first { FILE_FLAG_FIRST_PIPE_INSTANCE } else { FILE_FLAGS_AND_ATTRIBUTES(0) };
    let path = wide(format!(r"\\.\pipe\{name}"));
    // SAFETY: name and descriptor outlive the call, and the handle is owned right away.
    let handle = unsafe {
        OwnedHandle::new(CreateNamedPipeW(
            PCWSTR(path.as_ptr()),
            PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED | first,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            // One waits while the others are busy, and one is just being accepted.
            MAX_CLIENTS as u32 + 2,
            64 * 1024,
            16 * 1024,
            0,
            Some(&attributes),
        ))
    }
    .ok_or_else(std::io::Error::last_os_error)?;
    Pipe::new(handle).map_err(std::io::Error::other)
}

fn accept(shared: &Arc<Shared>) {
    let mut waiting: Option<Pipe> = None;
    let mut reported = false;
    while !shared.stopping.load(Ordering::Relaxed) {
        // Asked here, because a lock taken in the head of a `match` is held until its end.
        let first = lock(&shared.clients).is_empty();
        let pipe = match waiting.take() {
            Some(pipe) => pipe,
            None => match create_instance(&shared.name, first) {
                Ok(pipe) => {
                    reported = false;
                    pipe
                }
                Err(e) => {
                    if !std::mem::replace(&mut reported, true) {
                        (shared.log)(LogLevel::Warning, &format!("Named pipe error, trying again: {e}"));
                    }
                    let clients = lock(&shared.clients);
                    drop(
                        shared
                            .client_left
                            .wait_timeout_while(clients, RETRY, |_| !shared.stopping.load(Ordering::Relaxed)),
                    );
                    continue;
                }
            },
        };
        match pipe.accept(&Limits { stop: Some(&shared.stop), ..Limits::default() }) {
            Ok(()) => {}
            Err(PipeError::Stopped) => return,
            // The client left again at once. Using the same instance again keeps the name taken.
            Err(_) => {
                waiting = pipe.disconnect().then_some(pipe);
                continue;
            }
        }
        // Before anything else, so that the name is never free while the service runs.
        waiting = create_instance(&shared.name, false).ok();

        let cancel = Arc::new(AtomicBool::new(false));
        {
            let clients = lock(&shared.clients);
            let mut clients = shared
                .client_left
                .wait_while(clients, |c| c.len() >= MAX_CLIENTS && !shared.stopping.load(Ordering::Relaxed))
                .unwrap_or_else(|e| e.into_inner());
            if shared.stopping.load(Ordering::Relaxed) {
                return;
            }
            clients.push(cancel.clone());
        }
        let leaving = Leaving(shared.clone(), cancel);
        let served = std::thread::Builder::new().name("client".into()).stack_size(STACK).spawn(move || {
            if let Err(e) = serve(&leaving.0, &pipe, &leaving.1)
                && !matches!(e, PipeError::Closed | PipeError::Stopped)
            {
                (leaving.0.log)(LogLevel::Information, &format!("A client connection ended: {e}"));
            }
            // Before `leaving`: without clients the next instance has to be the first one with this name.
            drop(pipe);
        });
        if let Err(e) = served {
            (shared.log)(LogLevel::Warning, &format!("Could not serve a client: {e}"));
        }
    }
}

/// Makes room for the next client, also when serving failed.
struct Leaving(Arc<Shared>, Arc<AtomicBool>);

impl Drop for Leaving {
    fn drop(&mut self) {
        lock(&self.0.clients).retain(|c| !Arc::ptr_eq(c, &self.1));
        self.0.client_left.notify_all();
    }
}

fn serve(shared: &Shared, pipe: &Pipe, cancel: &AtomicBool) -> Result<(), PipeError> {
    let limits = Limits { stop: Some(&shared.stop), ..Limits::after(REQUEST_TIME) };
    let line = pipe.read_line(REQUEST_LIMIT, &limits)?;
    if line.is_empty() {
        return Ok(());
    }
    let response = match (serde_json::from_str::<IpcRequest>(&line), identify(pipe.raw())) {
        (Err(_), _) => IpcResponse::error("Invalid IPC request"),
        (_, Err(e)) => IpcResponse::error(format!("The account of the client could not be checked: {e}")),
        (Ok(request), Ok(caller)) => dispatch(shared, pipe, &request, &caller, cancel),
    };
    let text = serde_json::to_string(&response).unwrap_or_default();
    pipe.write_line(&text, &Limits { stop: Some(&shared.stop), ..Limits::after(ANSWER_TIME) })
}

/// Account of the client. Needs at least one message read from the pipe.
fn identify(pipe: HANDLE) -> std::io::Result<Caller> {
    // SAFETY: the pipe handle is valid. The thread goes back to its own identity below in every case.
    unsafe { ImpersonateNamedPipeClient(pipe) }.map_err(std::io::Error::other)?;
    let caller = Caller::from_impersonated_thread();
    // SAFETY: plain call. Working on with the identity of a client is not an option.
    if unsafe { RevertToSelf() }.is_err() {
        std::process::abort();
    }
    caller
}

/// Whether only the look of the program changes: its language and the performance monitor.
fn is_personal_change(old: &MinimalAdConfig, new: &MinimalAdConfig) -> bool {
    let personal = MinimalAdConfig {
        language: new.language.clone(),
        performance_monitor: new.performance_monitor.clone(),
        ..old.clone()
    };
    personal == *new
}

fn dispatch(shared: &Shared, pipe: &Pipe, request: &IpcRequest, caller: &Caller, cancel: &AtomicBool) -> IpcResponse {
    let runtime = &*shared.runtime;
    let manages = matches!(
        request.action.as_str(),
        "ToggleRealTime" | "ImportSignatureFile" | "RestoreQuarantine" | "DeleteQuarantine"
    );
    if manages && !caller.may_manage() {
        return IpcResponse::error(DENIED);
    }
    let path = || -> Result<PathBuf, IpcResponse> {
        access::checked_path(request.target_path.as_deref().unwrap_or_default()).map_err(IpcResponse::error)
    };
    let id = || {
        request
            .target_path
            .as_deref()
            .filter(|id| !id.trim().is_empty())
            .ok_or_else(|| IpcResponse::error("Missing quarantine ID"))
    };
    let answer = || -> Result<IpcResponse, IpcResponse> {
        let failed = |e: std::io::Error| IpcResponse::error(e.to_string());
        Ok(match request.action.as_str() {
            "GetTelemetry" => IpcResponse::ok(&runtime.telemetry()),
            "GetConfig" => IpcResponse::ok(&*runtime.config.load()),
            "SaveConfig" => {
                let text = request.payload_json.as_deref().filter(|p| !p.trim().is_empty());
                let text = text.ok_or_else(|| IpcResponse::error("Missing config payload"))?;
                let config = MinimalAdConfig::from_json(text).map_err(|_| IpcResponse::error("Invalid config JSON"))?;
                let _one = lock(&shared.settings);
                if !caller.may_manage() && !is_personal_change(&runtime.config.load(), &config) {
                    return Err(IpcResponse::error(DENIED));
                }
                runtime.save_config(&config).map_err(failed)?;
                apply_protection(runtime);
                IpcResponse::ok(&config)
            }
            "ToggleRealTime" => {
                let _one = lock(&shared.settings);
                let mut config = (*runtime.config.load()).clone();
                config.real_time_protection_enabled = !config.real_time_protection_enabled;
                runtime.config.save(&config).map_err(failed)?;
                apply_protection(runtime);
                IpcResponse::ok(&runtime.telemetry())
            }
            "ScanFile" => {
                let _slot = ScanSlot::take(shared)?;
                IpcResponse::ok(&runtime.scan_file(&path()?, Some(caller), cancel))
            }
            "ScanDirectory" => {
                let _slot = ScanSlot::take(shared)?;
                let mut checked = Instant::now();
                IpcResponse::ok(&runtime.scan_folder(&path()?, Some(caller), cancel, &mut |_| {
                    // Nobody waits for the result any more once the client is gone.
                    if checked.elapsed() > Duration::from_secs(1) {
                        checked = Instant::now();
                        if !pipe.is_connected() {
                            cancel.store(true, Ordering::Relaxed);
                        }
                    }
                }))
            }
            "UpdateSignatures" => IpcResponse::ok(&runtime.updater.update(cancel)),
            "ImportSignatureFile" => IpcResponse::ok(&runtime.updater.import(&path()?, Some(caller))),
            "ClearScanCache" => {
                runtime.scanner.cache().clear();
                runtime.scanner.cache().save();
                IpcResponse::ok(&true)
            }
            "ListQuarantine" => IpcResponse::ok(&runtime.quarantine.list()),
            "RestoreQuarantine" => {
                IpcResponse::ok(&runtime.quarantine.restore(id()?, None, Some(caller)).map_err(failed)?)
            }
            "DeleteQuarantine" => IpcResponse::ok(&runtime.quarantine.delete(id()?).map_err(failed)?),
            "InspectWsc" => IpcResponse::ok(&wsc::inspect()),
            "GetDefenderOptimizationState" => {
                let state = defender::query_current_state();
                IpcResponse::ok(&if caller.may_manage() { state } else { state.without_exclusions() })
            }
            other => IpcResponse::error(format!("Unknown IPC action '{other}'")),
        })
    };
    answer().unwrap_or_else(|refused| refused)
}

fn apply_protection(runtime: &AntivirusRuntime) {
    if runtime.config.load().real_time_protection_enabled {
        runtime.start_protection();
    } else {
        runtime.stop_protection();
    }
}

struct ScanSlot<'a>(&'a AtomicUsize);

impl<'a> ScanSlot<'a> {
    fn take(shared: &'a Shared) -> Result<Self, IpcResponse> {
        let slot = Self(&shared.scans);
        // On refusal, dropping `slot` takes the number back.
        if shared.scans.fetch_add(1, Ordering::Relaxed) < MAX_SCANS {
            Ok(slot)
        } else {
            Err(IpcResponse::error("Too many scans are running. Try again in a moment."))
        }
    }
}

impl Drop for ScanSlot<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn everyone_may_change_how_the_program_looks() {
        let old = MinimalAdConfig::default();
        let mut new = MinimalAdConfig { language: "fr-FR".into(), ..old.clone() };
        new.performance_monitor.font_size += 1.0;
        assert!(is_personal_change(&old, &new));
        assert!(is_personal_change(&old, &old));
        for change in [
            |c: &mut MinimalAdConfig| c.real_time_protection_enabled = false,
            |c: &mut MinimalAdConfig| c.trusted_dev_directories.push(r"C:\Users".into()),
            |c: &mut MinimalAdConfig| c.signature_feed_urls.push("https://example.com".into()),
            |c: &mut MinimalAdConfig| _ = c.other.insert("Unknown".into(), 1.into()),
        ] {
            let mut new = new.clone();
            change(&mut new);
            assert!(!is_personal_change(&old, &new));
        }
    }
}
