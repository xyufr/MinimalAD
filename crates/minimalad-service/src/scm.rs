//! Being started and stopped: by the Service Control Manager, or in a console.

use std::ffi::c_void;
use std::process::ExitCode;
use std::sync::{Arc, OnceLock};

use minimalad_ipc::LogLevel;
use minimalad_win32::wide;
use windows::Win32::Foundation::{ERROR_CALL_NOT_IMPLEMENTED, NO_ERROR};
use windows::Win32::System::Console::SetConsoleCtrlHandler;
use windows::Win32::System::Services::*;
use windows::core::{BOOL, PCWSTR, PWSTR};

use crate::log::Log;
use crate::{Stop, serve};

/// The name the C# installer registers.
const SERVICE_NAME: &str = "MinimalADService";
/// Time Windows gives for starting and stopping before it calls the service hung.
const PATIENCE_MS: u32 = 20_000;

/// Handlers of Windows get no usable context of their own in both modes, so the event lives here.
static STOP: OnceLock<Stop> = OnceLock::new();

fn stop() -> Option<&'static Stop> {
    if STOP.get().is_none() {
        let _ = STOP.set(Stop::new().ok()?);
    }
    STOP.get()
}

pub fn run_in_console() -> ExitCode {
    let Some(stop) = stop() else { return ExitCode::FAILURE };
    // SAFETY: the handler is a plain function that lives as long as the process. The first call takes back the
    // "ignore Ctrl+C" that a process inherits when a script started it in the background.
    unsafe {
        let _ = SetConsoleCtrlHandler(None, false);
        let _ = SetConsoleCtrlHandler(Some(on_console_event), true);
    }
    let log = Arc::new(Log::Console);
    match serve(stop, &log, || log.write(LogLevel::Information, "Ready. Press Ctrl+C to stop.")) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

unsafe extern "system" fn on_console_event(_event: u32) -> BOOL {
    if let Some(stop) = STOP.get() {
        stop.set();
    }
    true.into()
}

pub fn run_as_service() -> ExitCode {
    let mut name = wide(SERVICE_NAME);
    let table = [
        SERVICE_TABLE_ENTRYW { lpServiceName: PWSTR(name.as_mut_ptr()), lpServiceProc: Some(service_main) },
        SERVICE_TABLE_ENTRYW::default(),
    ];
    // SAFETY: the table ends with an empty entry and outlives the call, which returns when the service has stopped.
    match unsafe { StartServiceCtrlDispatcherW(table.as_ptr()) } {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("Windows starts this program as a service. For a test use --console. ({})", e.message());
            ExitCode::FAILURE
        }
    }
}

static STATUS: OnceLock<StatusHandle> = OnceLock::new();

struct StatusHandle(SERVICE_STATUS_HANDLE);

// SAFETY: `SetServiceStatus` may be called from any thread, and the handle is never closed.
unsafe impl Send for StatusHandle {}
// SAFETY: as above.
unsafe impl Sync for StatusHandle {}

fn report(state: SERVICE_STATUS_CURRENT_STATE, exit_code: u32) {
    let Some(handle) = STATUS.get() else { return };
    let pending = state == SERVICE_START_PENDING || state == SERVICE_STOP_PENDING;
    let status = SERVICE_STATUS {
        dwServiceType: SERVICE_WIN32_OWN_PROCESS,
        dwCurrentState: state,
        dwControlsAccepted: if state == SERVICE_RUNNING { SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN } else { 0 },
        dwWin32ExitCode: exit_code,
        dwServiceSpecificExitCode: 0,
        dwCheckPoint: u32::from(pending),
        dwWaitHint: if pending { PATIENCE_MS } else { 0 },
    };
    // SAFETY: the handle came from `RegisterServiceCtrlHandlerExW`.
    let _ = unsafe { SetServiceStatus(handle.0, &status) };
}

unsafe extern "system" fn on_control(control: u32, _kind: u32, _data: *mut c_void, _context: *mut c_void) -> u32 {
    match control {
        SERVICE_CONTROL_STOP | SERVICE_CONTROL_SHUTDOWN => {
            report(SERVICE_STOP_PENDING, 0);
            if let Some(stop) = STOP.get() {
                stop.set();
            }
            NO_ERROR.0
        }
        SERVICE_CONTROL_INTERROGATE => NO_ERROR.0,
        _ => ERROR_CALL_NOT_IMPLEMENTED.0,
    }
}

unsafe extern "system" fn service_main(_count: u32, _arguments: *mut PWSTR) {
    let stop = stop();
    let name = wide(SERVICE_NAME);
    // SAFETY: the name outlives the call and the handler is a plain function.
    let Ok(handle) = (unsafe { RegisterServiceCtrlHandlerExW(PCWSTR(name.as_ptr()), Some(on_control), None) }) else {
        return;
    };
    let _ = STATUS.set(StatusHandle(handle));
    report(SERVICE_START_PENDING, 0);
    let log = Arc::new(Log::event_log());
    let result = match stop {
        Some(stop) => serve(stop, &log, || report(SERVICE_RUNNING, 0)),
        None => Err(std::io::Error::last_os_error()),
    };
    let code = match result {
        Ok(()) => 0,
        Err(e) => {
            log.write(LogLevel::Warning, &format!("MinimalAD Service could not start: {e}"));
            e.raw_os_error().map_or(1, |code| code as u32)
        }
    };
    report(SERVICE_STOPPED, code);
}
