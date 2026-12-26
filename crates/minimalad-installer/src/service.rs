//! Registers, starts and stops the Windows service.

use std::time::{Duration, Instant};

use minimalad_win32::{OwnedHandle, wide};
use windows::Win32::Foundation::{
    ERROR_SERVICE_ALREADY_RUNNING, ERROR_SERVICE_DOES_NOT_EXIST, ERROR_SERVICE_NOT_ACTIVE, WAIT_OBJECT_0,
};
use windows::Win32::System::Services::*;
use windows::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject};
use windows::core::{Error, PCWSTR, PWSTR, Result};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServiceState {
    Stopped,
    Running,
    /// Starting, stopping or paused.
    Other,
}

/// What Windows does when the service crashes: pairs of `SC_ACTION_TYPE` and milliseconds.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FailureActions {
    pub reset_seconds: u32,
    pub actions: Vec<(i32, u32)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServiceConfig {
    /// Command line of the service, with the program in quotes.
    pub command: String,
    pub display_name: String,
    pub description: String,
    /// `SERVICE_START_TYPE`: 2 is automatic.
    pub start_type: u32,
    pub account: String,
    pub failure: FailureActions,
}

/// The one service of MinimalAD. A trait, so that tests never touch the real one.
pub trait ServiceControl {
    /// `None` when it is not registered.
    fn state(&self) -> Result<Option<ServiceState>>;
    fn config(&self) -> Result<Option<ServiceConfig>>;
    fn create(&self, config: &ServiceConfig) -> Result<()>;
    fn change(&self, config: &ServiceConfig) -> Result<()>;
    fn delete(&self) -> Result<()>;
    /// Returns once it runs.
    fn start(&self) -> Result<()>;
    /// Returns once its process has ended, because its files stay locked until then.
    fn stop(&self) -> Result<()>;
}

/// The real service manager.
pub struct WindowsServices {
    name: Vec<u16>,
}

const START_TIMEOUT: Duration = Duration::from_secs(30);
const STOP_TIMEOUT: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_millis(200);

struct ServiceHandle(SC_HANDLE);

impl Drop for ServiceHandle {
    fn drop(&mut self) {
        // SAFETY: the handle is owned and closed exactly once.
        let _ = unsafe { CloseServiceHandle(self.0) };
    }
}

fn failed(text: &str) -> Error {
    Error::new(windows::Win32::Foundation::E_FAIL, text)
}

impl Default for WindowsServices {
    fn default() -> Self {
        Self::new(minimalad_core::SERVICE_NAME)
    }
}

impl WindowsServices {
    pub fn new(name: &str) -> Self {
        Self { name: wide(name) }
    }

    fn manager(access: u32) -> Result<ServiceHandle> {
        // SAFETY: null names mean this PC and its active database.
        unsafe { OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), access) }.map(ServiceHandle)
    }

    fn open(&self, access: u32) -> Result<Option<ServiceHandle>> {
        let manager = Self::manager(SC_MANAGER_CONNECT)?;
        // SAFETY: the name is null-terminated.
        match unsafe { OpenServiceW(manager.0, PCWSTR(self.name.as_ptr()), access) } {
            Ok(handle) => Ok(Some(ServiceHandle(handle))),
            Err(e) if e.code() == ERROR_SERVICE_DOES_NOT_EXIST.to_hresult() => Ok(None),
            Err(e) => Err(e),
        }
    }

    fn open_existing(&self, access: u32) -> Result<ServiceHandle> {
        self.open(access)?.ok_or_else(|| Error::from_hresult(ERROR_SERVICE_DOES_NOT_EXIST.to_hresult()))
    }

    fn set_details(service: &ServiceHandle, config: &ServiceConfig) -> Result<()> {
        let mut description = wide(&config.description);
        let info = SERVICE_DESCRIPTIONW { lpDescription: PWSTR(description.as_mut_ptr()) };
        let mut actions: Vec<SC_ACTION> = config
            .failure
            .actions
            .iter()
            .map(|(kind, delay)| SC_ACTION { Type: SC_ACTION_TYPE(*kind), Delay: *delay })
            .collect();
        // With no actions the pointer must still not be null, otherwise Windows keeps the current ones.
        let count = actions.len() as u32;
        actions.push(SC_ACTION::default());
        let mut empty = [0u16];
        let failure = SERVICE_FAILURE_ACTIONSW {
            dwResetPeriod: config.failure.reset_seconds,
            lpRebootMsg: PWSTR(empty.as_mut_ptr()),
            lpCommand: PWSTR(empty.as_mut_ptr()),
            cActions: count,
            lpsaActions: actions.as_mut_ptr(),
        };
        // SAFETY: each structure is what its information level asks for, and everything outlives the calls.
        unsafe {
            ChangeServiceConfig2W(service.0, SERVICE_CONFIG_DESCRIPTION, Some((&raw const info).cast()))?;
            ChangeServiceConfig2W(service.0, SERVICE_CONFIG_FAILURE_ACTIONS, Some((&raw const failure).cast()))
        }
    }

    fn status(service: &ServiceHandle) -> Result<SERVICE_STATUS_PROCESS> {
        let mut status = SERVICE_STATUS_PROCESS::default();
        let mut needed = 0;
        // SAFETY: the slice covers exactly the structure, which consists of plain numbers.
        unsafe {
            let bytes =
                std::slice::from_raw_parts_mut((&raw mut status).cast::<u8>(), size_of::<SERVICE_STATUS_PROCESS>());
            QueryServiceStatusEx(service.0, SC_STATUS_PROCESS_INFO, Some(bytes), &mut needed)?;
        }
        Ok(status)
    }

    /// Reads a structure of unknown length. The buffer is made of u64 to be aligned for it.
    fn query(mut call: impl FnMut(*mut u8, u32, *mut u32) -> Result<()>) -> Result<Vec<u64>> {
        // 8 KB is the documented maximum of both queries.
        let mut buffer = vec![0u64; 1024];
        let mut needed = 0;
        call(buffer.as_mut_ptr().cast(), 8192, &mut needed)?;
        Ok(buffer)
    }
}

/// # Safety
/// `text` must be null or a null-terminated string.
unsafe fn copy(text: PWSTR) -> String {
    // SAFETY: guaranteed by the caller.
    if text.is_null() { String::new() } else { String::from_utf16_lossy(unsafe { text.as_wide() }) }
}

impl ServiceControl for WindowsServices {
    fn state(&self) -> Result<Option<ServiceState>> {
        let Some(service) = self.open(SERVICE_QUERY_STATUS)? else { return Ok(None) };
        Ok(Some(match Self::status(&service)?.dwCurrentState {
            SERVICE_STOPPED => ServiceState::Stopped,
            SERVICE_RUNNING => ServiceState::Running,
            _ => ServiceState::Other,
        }))
    }

    fn config(&self) -> Result<Option<ServiceConfig>> {
        let Some(service) = self.open(SERVICE_QUERY_CONFIG)? else { return Ok(None) };
        // SAFETY: the buffers are as large as stated, and the strings in them are copied while they live.
        unsafe {
            let main = Self::query(|p, size, needed| QueryServiceConfigW(service.0, Some(p.cast()), size, needed))?;
            let main = &*main.as_ptr().cast::<QUERY_SERVICE_CONFIGW>();
            let detail = |level| {
                Self::query(|p, size, needed| {
                    let bytes = std::slice::from_raw_parts_mut(p, size as usize);
                    QueryServiceConfig2W(service.0, level, Some(bytes), needed)
                })
            };
            let description = detail(SERVICE_CONFIG_DESCRIPTION)?;
            let failure = detail(SERVICE_CONFIG_FAILURE_ACTIONS)?;
            let failure = &*failure.as_ptr().cast::<SERVICE_FAILURE_ACTIONSW>();
            let actions = if failure.lpsaActions.is_null() {
                Vec::new()
            } else {
                std::slice::from_raw_parts(failure.lpsaActions, failure.cActions as usize)
                    .iter()
                    .map(|a| (a.Type.0, a.Delay))
                    .collect()
            };
            Ok(Some(ServiceConfig {
                command: copy(main.lpBinaryPathName),
                display_name: copy(main.lpDisplayName),
                description: copy((*description.as_ptr().cast::<SERVICE_DESCRIPTIONW>()).lpDescription),
                start_type: main.dwStartType.0,
                account: copy(main.lpServiceStartName),
                failure: FailureActions { reset_seconds: failure.dwResetPeriod, actions },
            }))
        }
    }

    fn create(&self, config: &ServiceConfig) -> Result<()> {
        let manager = Self::manager(SC_MANAGER_CONNECT | SC_MANAGER_CREATE_SERVICE)?;
        let (command, display, account) = (wide(&config.command), wide(&config.display_name), wide(&config.account));
        // SAFETY: all strings are null-terminated and outlive the call.
        let service = ServiceHandle(unsafe {
            CreateServiceW(
                manager.0,
                PCWSTR(self.name.as_ptr()),
                PCWSTR(display.as_ptr()),
                SERVICE_ALL_ACCESS,
                SERVICE_WIN32_OWN_PROCESS,
                SERVICE_START_TYPE(config.start_type),
                SERVICE_ERROR_NORMAL,
                PCWSTR(command.as_ptr()),
                PCWSTR::null(),
                None,
                PCWSTR::null(),
                PCWSTR(account.as_ptr()),
                PCWSTR::null(),
            )
        }?);
        Self::set_details(&service, config).inspect_err(|_| {
            // SAFETY: the service was created a moment ago and must not stay half configured.
            let _ = unsafe { DeleteService(service.0) };
        })
    }

    fn change(&self, config: &ServiceConfig) -> Result<()> {
        // Setting a restart action needs the right to start the service.
        let service = self.open_existing(SERVICE_CHANGE_CONFIG | SERVICE_START)?;
        let (command, display, account) = (wide(&config.command), wide(&config.display_name), wide(&config.account));
        // SAFETY: all strings are null-terminated and outlive the call.
        unsafe {
            ChangeServiceConfigW(
                service.0,
                SERVICE_WIN32_OWN_PROCESS,
                SERVICE_START_TYPE(config.start_type),
                SERVICE_ERROR_NORMAL,
                PCWSTR(command.as_ptr()),
                PCWSTR::null(),
                None,
                PCWSTR::null(),
                PCWSTR(account.as_ptr()),
                PCWSTR::null(),
                PCWSTR(display.as_ptr()),
            )?;
        }
        Self::set_details(&service, config)
    }

    fn delete(&self) -> Result<()> {
        let Some(service) = self.open(windows::Win32::Storage::FileSystem::DELETE.0)? else { return Ok(()) };
        // SAFETY: the handle is open with the right to delete.
        unsafe { DeleteService(service.0) }
    }

    fn start(&self) -> Result<()> {
        let service = self.open_existing(SERVICE_START | SERVICE_QUERY_STATUS)?;
        // SAFETY: the handle is open with the right to start.
        match unsafe { StartServiceW(service.0, None) } {
            Err(e) if e.code() != ERROR_SERVICE_ALREADY_RUNNING.to_hresult() => return Err(e),
            _ => {}
        }
        let begin = Instant::now();
        loop {
            let status = Self::status(&service)?;
            match status.dwCurrentState {
                SERVICE_RUNNING => return Ok(()),
                SERVICE_STOPPED => {
                    let code = status.dwWin32ExitCode;
                    return Err(failed(&format!("The service stopped right after its start (code {code}).")));
                }
                _ if begin.elapsed() > START_TIMEOUT => return Err(failed("The service does not finish starting.")),
                _ => std::thread::sleep(POLL),
            }
        }
    }

    fn stop(&self) -> Result<()> {
        let Some(service) = self.open(SERVICE_STOP | SERVICE_QUERY_STATUS)? else { return Ok(()) };
        // Opened before stopping: afterwards the number could belong to another process.
        let id = Self::status(&service)?.dwProcessId;
        // SAFETY: the handle is owned right away.
        let process = (id != 0)
            .then(|| unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, id).ok().and_then(|h| OwnedHandle::new(h)) })
            .flatten();
        let begin = Instant::now();
        let mut asked = false;
        loop {
            match Self::status(&service)?.dwCurrentState {
                SERVICE_STOPPED => break,
                _ if begin.elapsed() > STOP_TIMEOUT => return Err(failed("The service does not stop.")),
                SERVICE_STOP_PENDING => {}
                // A service that is still starting refuses, so it is asked again.
                _ if !asked => {
                    let mut status = SERVICE_STATUS::default();
                    // SAFETY: the handle is open with the right to stop.
                    match unsafe { ControlService(service.0, SERVICE_CONTROL_STOP, &mut status) } {
                        Ok(()) => asked = true,
                        Err(e) if e.code() == ERROR_SERVICE_NOT_ACTIVE.to_hresult() => break,
                        Err(e)
                            if e.code()
                                == windows::Win32::Foundation::ERROR_SERVICE_CANNOT_ACCEPT_CTRL.to_hresult() => {}
                        Err(e) => return Err(e),
                    }
                }
                _ => {}
            }
            std::thread::sleep(POLL);
        }
        if let Some(process) = process {
            // SAFETY: the handle is owned and has SYNCHRONIZE access.
            if unsafe { WaitForSingleObject(process.raw(), 10_000) } != WAIT_OBJECT_0 {
                return Err(failed("The service stopped, but its program is still running."));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Read only, on services that every Windows has.
    #[test]
    fn reads_real_services() {
        let none = WindowsServices::new("MinimalAD-Test-None");
        assert_eq!(none.state().unwrap(), None);
        assert_eq!(none.config().unwrap(), None);

        let log = WindowsServices::new("EventLog");
        assert_eq!(log.state().unwrap(), Some(ServiceState::Running));
        let config = log.config().unwrap().unwrap();
        assert!(config.command.to_lowercase().contains("svchost.exe"), "{config:?}");
        assert_eq!(config.start_type, 2);
        assert!(!config.failure.actions.is_empty() && !config.display_name.is_empty());
    }

    /// Without administrator rights Windows refuses, and nothing is reported as done.
    #[test]
    fn refusals_are_errors() {
        if minimalad_win32::process::is_elevated() {
            return;
        }
        let none = WindowsServices::new("MinimalAD-Test-None");
        let config = ServiceConfig {
            command: String::new(),
            display_name: String::new(),
            description: String::new(),
            start_type: 3,
            account: String::new(),
            failure: FailureActions::default(),
        };
        assert!(none.create(&config).is_err());
        assert!(none.change(&config).is_err());
        assert!(none.start().is_err());
        assert!(none.stop().is_ok() && none.delete().is_ok(), "nothing to do");
    }
}
