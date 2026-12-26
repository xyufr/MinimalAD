//! The event log of Windows for the service, the console for `--console`.

use minimalad_ipc::LogLevel;
use minimalad_win32::wide;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::EventLog::{
    DeregisterEventSource, EVENTLOG_WARNING_TYPE, RegisterEventSourceW, ReportEventW,
};
use windows::core::PCWSTR;

/// The source name the C# version uses.
const SOURCE: &str = "MinimalAD.Service";

pub enum Log {
    Console,
    EventLog(EventSource),
}

pub struct EventSource(HANDLE);

// SAFETY: event log handles may be used from any thread.
unsafe impl Send for EventSource {}
// SAFETY: as above; `ReportEventW` does not change the handle.
unsafe impl Sync for EventSource {}

impl Drop for EventSource {
    fn drop(&mut self) {
        // SAFETY: the handle came from `RegisterEventSourceW` and is closed once.
        let _ = unsafe { DeregisterEventSource(self.0) };
    }
}

impl Log {
    /// Without the event log, messages go to a console nobody sees, which is harmless.
    pub fn event_log() -> Self {
        let name = wide(SOURCE);
        // SAFETY: the name is null-terminated and outlives the call.
        match unsafe { RegisterEventSourceW(PCWSTR::null(), PCWSTR(name.as_ptr())) } {
            Ok(handle) => Log::EventLog(EventSource(handle)),
            Err(_) => Log::Console,
        }
    }

    /// Like the C# version, the event log only gets warnings.
    pub fn write(&self, level: LogLevel, text: &str) {
        use std::io::Write;
        match self {
            // Not `println!`, which panics when the console is gone.
            Log::Console => drop(writeln!(std::io::stdout(), "{level:?}: {text}")),
            Log::EventLog(source) if level == LogLevel::Warning => {
                let text = wide(text);
                // SAFETY: the text is null-terminated and outlives the call.
                let _ = unsafe {
                    ReportEventW(source.0, EVENTLOG_WARNING_TYPE, 0, 0, None, 0, Some(&[PCWSTR(text.as_ptr())]), None)
                };
            }
            Log::EventLog(_) => {}
        }
    }
}
