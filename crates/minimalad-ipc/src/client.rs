//! What a window uses. Asks the service, and does the work itself when there is none.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use minimalad_antivirus::access::{self, SID_ADMINISTRATORS, SID_SYSTEM};
use minimalad_antivirus::{AntivirusRuntime, defender, wsc};
use minimalad_core::config::MinimalAdConfig;
use minimalad_core::i18n::t;
use minimalad_core::{paths, tf};
use minimalad_win32::{OwnedHandle, wide};
use serde::de::DeserializeOwned;
use windows::Win32::Foundation::{ERROR_PIPE_BUSY, HLOCAL, LocalFree};
use windows::Win32::Security::Authorization::{GetSecurityInfo, SE_KERNEL_OBJECT};
use windows::Win32::Security::{OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_OVERLAPPED, FILE_SHARE_MODE, OPEN_EXISTING, SECURITY_IMPERSONATION, SECURITY_SQOS_PRESENT,
};
use windows::Win32::System::Pipes::{GetNamedPipeServerSessionId, WaitNamedPipeW};
use windows::core::PCWSTR;

use crate::pipe::{Limits, Pipe, PipeError};
use crate::protocol::*;

/// Only while every instance of the pipe is busy. Without a service there is no waiting at all.
const CONNECT_TIME: Duration = Duration::from_secs(3);
const QUICK: Duration = Duration::from_secs(3);
/// A scan of a whole drive takes long. It ends early when the window sets the cancel flag.
const FOLDER_SCAN_TIME: Duration = Duration::from_secs(4 * 60 * 60);
const ANSWER_LIMIT: usize = 64 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClientError {
    /// The service said no, with its reason. The text of `Display` is for the user, in the current language.
    Refused(String),
    /// The service took the request but did not answer. It may still have done the work.
    NoAnswer(String),
    Cancelled,
    /// There is no service, and doing it in this process failed.
    Local(String),
}

impl ClientError {
    /// The service only does this for administrator accounts.
    pub fn is_denied(&self) -> bool {
        matches!(self, ClientError::Refused(reason) if reason == crate::server::DENIED)
    }
}

impl std::fmt::Display for ClientError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            _ if self.is_denied() => f.write_str(t("SecDenied")),
            ClientError::Refused(reason) | ClientError::Local(reason) => f.write_str(reason),
            ClientError::NoAnswer(reason) => f.write_str(&tf!("SecNoAnswerFmt", reason)),
            ClientError::Cancelled => f.write_str(t("SecScanCancelled")),
        }
    }
}

impl std::error::Error for ClientError {}

type Result<T> = std::result::Result<T, ClientError>;

enum CallError {
    /// Nothing was sent, so doing the work here is always right.
    NoService,
    Answered(ClientError),
}

pub struct MinimalAdClient {
    data_root: PathBuf,
    pipe: String,
    /// Also accept a service that runs as the same user. Only with a redirected data folder.
    accept_own: bool,
    /// Signatures and cache take memory, so they are only loaded when no service answers.
    local: OnceLock<AntivirusRuntime>,
    connected: AtomicBool,
}

impl Default for MinimalAdClient {
    fn default() -> Self {
        Self::new()
    }
}

impl MinimalAdClient {
    /// For the data folder of this process, see `minimalad_core::paths`.
    pub fn new() -> Self {
        Self::with(paths::data_root(), pipe_name(), paths::is_redirected())
    }

    fn with(data_root: PathBuf, pipe: String, accept_own: bool) -> Self {
        Self { data_root, pipe, accept_own, local: OnceLock::new(), connected: AtomicBool::new(false) }
    }

    /// Whether the last call reached the service.
    pub fn is_connected(&self) -> bool {
        self.connected.load(Ordering::Relaxed)
    }

    /// Whether this process had to load its own signatures and cache.
    pub fn uses_local_engine(&self) -> bool {
        self.local.get().is_some()
    }

    fn local(&self) -> &AntivirusRuntime {
        self.local.get_or_init(|| AntivirusRuntime::new(self.data_root.clone()))
    }

    pub fn telemetry(&self) -> ServiceTelemetrySnapshot {
        self.read(&IpcRequest::new("GetTelemetry"), QUICK).unwrap_or_else(|| {
            let local = self.local();
            ServiceTelemetrySnapshot {
                service_connected: false,
                service_cpu_percent: 0.0,
                active_watched_directories: local.config.load().monitored_directories.clone(),
                ..local.telemetry()
            }
        })
    }

    pub fn config(&self) -> MinimalAdConfig {
        self.ask(&IpcRequest::new("GetConfig"), QUICK, None)
            .ok()
            .and_then(|json| MinimalAdConfig::from_json(&json).ok())
            .unwrap_or_else(|| (*self.local().config.load()).clone())
    }

    pub fn save_config(&self, config: &MinimalAdConfig) -> Result<()> {
        let mut request = IpcRequest::new("SaveConfig");
        request.payload_json = Some(serde_json::to_string(config).map_err(|e| ClientError::Local(e.to_string()))?);
        self.change(&request, QUICK, |local| local.save_config(config).map_err(|e| e.to_string()))
    }

    pub fn toggle_real_time(&self) -> Result<ServiceTelemetrySnapshot> {
        match self.ask(&IpcRequest::new("ToggleRealTime"), QUICK, None) {
            Ok(json) => parse(&json),
            Err(CallError::Answered(e)) => Err(e),
            Err(CallError::NoService) => {
                let store = &self.local().config;
                let mut config = (*store.load()).clone();
                config.real_time_protection_enabled = !config.real_time_protection_enabled;
                store.save(&config).map_err(|e| ClientError::Local(e.to_string()))?;
                Ok(self.telemetry())
            }
        }
    }

    /// Scans one file. A threat may be moved to the quarantine, depending on the settings.
    pub fn scan_file(&self, path: &Path, cancel: &AtomicBool) -> Result<ScanResult> {
        let request = IpcRequest::new("ScanFile").target(path.to_string_lossy());
        // Two minutes, because the external engine loads its signatures for every file.
        match self.ask(&request, Duration::from_secs(120), Some(cancel)) {
            Ok(json) => parse(&json),
            Err(CallError::Answered(e)) => Err(e),
            Err(CallError::NoService) => Ok(self.local().scan_file(path, None, cancel)),
        }
    }

    /// Scans a folder. `progress` gets every result, but only when this process does the scan.
    pub fn scan_directory(
        &self,
        folder: &Path,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(&ScanResult),
    ) -> Result<DirectoryScanSummary> {
        let request = IpcRequest::new("ScanDirectory").target(folder.to_string_lossy());
        match self.ask(&request, FOLDER_SCAN_TIME, Some(cancel)) {
            Ok(json) => parse(&json),
            Err(CallError::Answered(e)) => Err(e),
            Err(CallError::NoService) => Ok(self.local().scan_folder(folder, None, cancel, progress)),
        }
    }

    pub fn update_signatures(&self, cancel: &AtomicBool) -> Result<SignatureUpdateResult> {
        match self.ask(&IpcRequest::new("UpdateSignatures"), Duration::from_secs(20 * 60), Some(cancel)) {
            Ok(json) => parse(&json),
            Err(CallError::Answered(e)) => Err(e),
            Err(CallError::NoService) => Ok(self.local().updater.update(cancel)),
        }
    }

    pub fn import_signature_file(&self, file: &Path) -> Result<SignatureUpdateResult> {
        let request = IpcRequest::new("ImportSignatureFile").target(file.to_string_lossy());
        match self.ask(&request, Duration::from_secs(60), None) {
            Ok(json) => parse(&json),
            Err(CallError::Answered(e)) => Err(e),
            Err(CallError::NoService) => Ok(self.local().updater.import(file, None)),
        }
    }

    pub fn clear_scan_cache(&self) -> Result<()> {
        self.change(&IpcRequest::new("ClearScanCache"), QUICK, |local| {
            local.scanner.cache().clear();
            local.scanner.cache().save();
            Ok(())
        })
    }

    pub fn list_quarantine(&self) -> Vec<QuarantineItem> {
        self.read(&IpcRequest::new("ListQuarantine"), QUICK).unwrap_or_else(|| self.local().quarantine.list())
    }

    /// `Ok(false)` when the item no longer exists. The file is written with the rights of this window.
    pub fn restore_quarantine(&self, id: &str) -> Result<bool> {
        self.quarantine("RestoreQuarantine", id, |local| local.quarantine.restore(id, None, None))
    }

    /// `Ok(false)` when the item no longer exists.
    pub fn delete_quarantine(&self, id: &str) -> Result<bool> {
        self.quarantine("DeleteQuarantine", id, |local| local.quarantine.delete(id))
    }

    fn quarantine(
        &self,
        action: &str,
        id: &str,
        here: impl FnOnce(&AntivirusRuntime) -> std::io::Result<bool>,
    ) -> Result<bool> {
        match self.ask(&IpcRequest::new(action).target(id), Duration::from_secs(60), None) {
            Ok(json) => parse(&json),
            Err(CallError::Answered(e)) => Err(e),
            Err(CallError::NoService) => here(self.local()).map_err(|e| ClientError::Local(e.to_string())),
        }
    }

    pub fn inspect_wsc(&self) -> WscComplianceReport {
        self.read(&IpcRequest::new("InspectWsc"), Duration::from_secs(20)).unwrap_or_else(wsc::inspect)
    }

    /// The service can also see the exclusions, which Windows hides from windows without administrator rights.
    pub fn defender_state(&self) -> DefenderOptimizationState {
        self.read(&IpcRequest::new("GetDefenderOptimizationState"), Duration::from_secs(5))
            .filter(|state: &DefenderOptimizationState| state.query_succeeded && !state.exclusions_require_admin)
            .unwrap_or_else(defender::query_current_state)
    }

    /// For information that this process can also find out itself: any failure means "do it here".
    fn read<T: DeserializeOwned>(&self, request: &IpcRequest, time: Duration) -> Option<T> {
        self.ask(request, time, None).ok().and_then(|json| serde_json::from_str(&json).ok())
    }

    /// For changes. Once the service has the request, doing it again here could do it twice.
    fn change(
        &self,
        request: &IpcRequest,
        time: Duration,
        here: impl FnOnce(&AntivirusRuntime) -> std::result::Result<(), String>,
    ) -> Result<()> {
        match self.ask(request, time, None) {
            Ok(_) => Ok(()),
            Err(CallError::Answered(e)) => Err(e),
            Err(CallError::NoService) => here(self.local()).map_err(ClientError::Local),
        }
    }

    /// The payload of the answer.
    fn ask(
        &self,
        request: &IpcRequest,
        time: Duration,
        cancel: Option<&AtomicBool>,
    ) -> std::result::Result<String, CallError> {
        let answered = |e| CallError::Answered(e);
        let opened = connect(&self.pipe);
        let pipe = opened.as_ref().ok().filter(|pipe| is_service(pipe, self.accept_own));
        self.connected.store(pipe.is_some(), Ordering::Relaxed);
        let Some(pipe) = pipe else {
            // A busy service is still there, so changes must not be made behind its back.
            return Err(match opened {
                Err(NoPipe::Busy) => answered(ClientError::NoAnswer(t("SecNoAnswerBusy").into())),
                _ => CallError::NoService,
            });
        };
        let limits = Limits { cancel, ..Limits::after(time) };
        let text = serde_json::to_string(request).map_err(|e| answered(ClientError::Local(e.to_string())))?;
        let line =
            pipe.write_line(&text, &limits).and_then(|()| pipe.read_line(ANSWER_LIMIT, &limits)).map_err(|e| {
                answered(match e {
                    PipeError::Stopped => ClientError::Cancelled,
                    PipeError::Timeout => ClientError::NoAnswer(t("SecNoAnswerTime").into()),
                    PipeError::Closed => ClientError::NoAnswer(t("SecNoAnswerBroken").into()),
                    e => ClientError::NoAnswer(e.to_string()),
                })
            })?;
        let response: IpcResponse =
            serde_json::from_str(&line).map_err(|_| answered(ClientError::NoAnswer(t("SecNoAnswerBroken").into())))?;
        match response.payload_json {
            Some(payload) if response.success => Ok(payload),
            _ => Err(answered(ClientError::Refused(response.error_message.unwrap_or_default()))),
        }
    }
}

impl Drop for MinimalAdClient {
    fn drop(&mut self) {
        if let Some(local) = self.local.get() {
            local.scanner.cache().save();
        }
    }
}

fn parse<T: DeserializeOwned>(json: &str) -> Result<T> {
    serde_json::from_str(json).map_err(|_| ClientError::NoAnswer(t("SecNoAnswerBroken").into()))
}

#[derive(Debug, PartialEq)]
enum NoPipe {
    Missing,
    Busy,
}

/// Fails at once when there is no such pipe. When all instances are busy it waits a moment.
fn connect(name: &str) -> std::result::Result<Pipe, NoPipe> {
    // Everything but the right to create an instance, which only the service has.
    const ACCESS: u32 = 0x0012_019b;
    let path = wide(format!(r"\\.\pipe\{name}"));
    let path = PCWSTR(path.as_ptr());
    let deadline = Instant::now() + CONNECT_TIME;
    loop {
        // SAFETY: the name is null-terminated and outlives the call; the handle is owned right away. The service may
        // act on our behalf, which it needs for opening files. Nothing is sent before it is checked.
        let opened = unsafe {
            CreateFileW(
                path,
                ACCESS,
                FILE_SHARE_MODE(0),
                None,
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IMPERSONATION,
                None,
            )
        };
        match opened {
            // SAFETY: a new handle nobody else owns.
            Ok(handle) => {
                let handle = unsafe { OwnedHandle::new(handle) }.ok_or(NoPipe::Missing)?;
                return Pipe::new(handle).map_err(|_| NoPipe::Missing);
            }
            Err(e) if e.code() == ERROR_PIPE_BUSY.to_hresult() => {
                let left = deadline.saturating_duration_since(Instant::now()).as_millis() as u32;
                // SAFETY: as above. A time of 0 would mean the default of the pipe.
                if left == 0 || !unsafe { WaitNamedPipeW(path, left) }.as_bool() {
                    return Err(NoPipe::Busy);
                }
            }
            Err(_) => return Err(NoPipe::Missing),
        }
    }
}

/// Any program can create a pipe with this name while the service is not running. Only SYSTEM and administrators can
/// make themselves its owner, and only services run in session 0.
fn is_service(pipe: &Pipe, accept_own: bool) -> bool {
    let (mut owner, mut descriptor) = (PSID::default(), PSECURITY_DESCRIPTOR::default());
    // SAFETY: the owner points into the descriptor, which is freed after the owner was copied to text.
    let owner = unsafe {
        let code = GetSecurityInfo(
            pipe.raw(),
            SE_KERNEL_OBJECT,
            OWNER_SECURITY_INFORMATION,
            Some(&mut owner),
            None,
            None,
            None,
            Some(&mut descriptor),
        );
        if code.0 != 0 {
            return false;
        }
        let text = access::sid_text(owner);
        LocalFree(Some(HLOCAL(descriptor.0)));
        text
    };
    let Some(owner) = owner else { return false };
    if accept_own && owner == access::own_sid() {
        return true;
    }
    let mut session = u32::MAX;
    // SAFETY: one output value.
    let read = unsafe { GetNamedPipeServerSessionId(pipe.raw(), &mut session) };
    [SID_SYSTEM, SID_ADMINISTRATORS].contains(&owner.as_str()) && read.is_ok() && session == 0
}

#[cfg(test)]
mod tests;
