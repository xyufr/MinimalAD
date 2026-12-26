//! Real-time protection, scheduled signature updates and the pipe for the windows.
//!
//! Installed as `MinimalAD.Service.exe`. Cargo cannot build a program with a dot in its name, so packaging renames it.
//!
//! Windows starts it as the service `MinimalADService`. With `--console` it runs in a console until Ctrl+C.

mod log;
mod scm;

use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use minimalad_antivirus::AntivirusRuntime;
use minimalad_core::paths;
use minimalad_ipc::{LogLevel, Server, pipe_name};
use minimalad_win32::OwnedHandle;
use windows::Win32::Foundation::WAIT_OBJECT_0;
use windows::Win32::System::LibraryLoader::{LOAD_LIBRARY_SEARCH_SYSTEM32, SetDefaultDllDirectories};
use windows::Win32::System::Threading::{CreateEventW, SetEvent, WaitForSingleObject};

use crate::log::Log;

const HOUR: Duration = Duration::from_secs(60 * 60);
/// How often buffers are freed and the cache is written. The only regular wake-up of this process.
const TIDY: Duration = Duration::from_secs(10 * 60);

fn main() -> ExitCode {
    // SAFETY: plain call before any library is loaded by name: only System32 counts, not the program folder.
    let _ = unsafe { SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32) };
    match std::env::args().nth(1).as_deref() {
        Some("--console") => scm::run_in_console(),
        Some(_) => {
            eprintln!("Usage: MinimalAD.Service.exe [--console]\nWithout arguments only Windows can start it.");
            ExitCode::from(2)
        }
        None => scm::run_as_service(),
    }
}

/// Asks the service to end. Can be used from any thread.
pub struct Stop {
    event: OwnedHandle,
    flag: AtomicBool,
}

impl Stop {
    fn new() -> windows::core::Result<Self> {
        // SAFETY: an unnamed manual-reset event, owned right away.
        let event = unsafe { OwnedHandle::new(CreateEventW(None, true, false, None)?) };
        Ok(Self { event: event.ok_or_else(windows::core::Error::from_thread)?, flag: AtomicBool::new(false) })
    }

    fn set(&self) {
        self.flag.store(true, Ordering::Relaxed);
        // SAFETY: the event is owned by `self`.
        let _ = unsafe { SetEvent(self.event.raw()) };
    }

    /// True when the service has to end.
    fn wait(&self, time: Duration) -> bool {
        let milliseconds = u32::try_from(time.as_millis()).unwrap_or(u32::MAX - 1);
        // SAFETY: as above.
        unsafe { WaitForSingleObject(self.event.raw(), milliseconds) == WAIT_OBJECT_0 }
    }
}

/// Does the work until `stop` is set. `started` is called once clients can connect.
fn serve(stop: &Stop, log: &Arc<Log>, started: impl FnOnce()) -> std::io::Result<()> {
    let runtime = Arc::new(AntivirusRuntime::new(paths::data_root()));
    log.write(
        LogLevel::Information,
        &format!("MinimalAD Service starting. Active engine: {}", runtime.scanner.active_engine()),
    );
    if runtime.config.load().real_time_protection_enabled {
        runtime.start_protection();
    }
    let for_server = log.clone();
    let mut server =
        Server::start(runtime.clone(), pipe_name(), Arc::new(move |level, text| for_server.write(level, text)))?;
    started();

    let mut last_update = Instant::now();
    loop {
        // Read again every time, so that a new interval counts from now on and not after the old one.
        let interval = update_interval(runtime.config.load().auto_update_interval_hours);
        let left = interval.map_or(TIDY, |i| i.saturating_sub(last_update.elapsed()));
        if stop.wait(left.min(TIDY)) {
            break;
        }
        if interval.is_some_and(|i| last_update.elapsed() >= i) {
            last_update = Instant::now();
            let result = runtime.updater.update(&stop.flag);
            let level = if result.success { LogLevel::Information } else { LogLevel::Warning };
            log.write(level, &format!("Scheduled signature check: {} - {}", result.success, result.message));
        }
        runtime.tidy();
    }
    server.stop();
    runtime.stop_protection();
    runtime.scanner.cache().save();
    log.write(LogLevel::Information, "MinimalAD Service stopped cleanly.");
    Ok(())
}

/// `None` when updates are switched off.
fn update_interval(hours: i32) -> Option<Duration> {
    (hours > 0).then(|| HOUR * hours.clamp(1, 168) as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_update_interval_has_limits() {
        assert_eq!(update_interval(0), None);
        assert_eq!(update_interval(-5), None);
        assert_eq!(update_interval(6), Some(HOUR * 6));
        assert_eq!(update_interval(100_000), Some(HOUR * 168));
    }

    #[test]
    fn waiting_ends_when_asked() {
        let stop = Stop::new().unwrap();
        assert!(!stop.wait(Duration::from_millis(1)));
        stop.set();
        assert!(stop.wait(Duration::from_secs(60)));
    }
}
