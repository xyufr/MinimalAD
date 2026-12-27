//! `logs\ui.log`: the steps of the start, the graphics driver, and when the windows stop answering.
//!
//! Written by a thread of its own and flushed after every line, so that the last step is there when somebody has to
//! switch the PC off. Holds no names of files or users. Without write access there is no log, which is harmless.

use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicIsize, Ordering::SeqCst};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use minimalad_core::paths;
use minimalad_core::time::Ticks;
use minimalad_win32::registry::{Hive, Key};
use windows::Win32::Foundation::{ERROR_TIMEOUT, GetLastError, HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{SMTO_NORMAL, SendMessageTimeoutW, WM_NULL};

/// The file before this one is kept as `ui.old.log`.
const SIZE_LIMIT: u64 = 256 * 1024;
/// Shorter pauses are not worth a line.
const PATIENCE: Duration = Duration::from_secs(2);
/// Most trouble happens at the start. Later, looking less often costs nothing.
const START: Duration = Duration::from_secs(60);
/// During this time a regular sign of life shows when exactly everything stopped.
const SIGNS: Duration = Duration::from_secs(180);
const SIGN_INTERVAL: Duration = Duration::from_secs(5);
const DISPLAY_ADAPTERS: &str = r"SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}";

struct Log {
    lines: Mutex<Sender<String>>,
    file: PathBuf,
    begun: Instant,
    /// What the UI thread is doing before it handles messages.
    step: Mutex<Option<(&'static str, Instant)>>,
    /// Asked whether it answers. 0 for none.
    window: AtomicIsize,
}

static LOG: OnceLock<Log> = OnceLock::new();

/// Starts the log. Without this, all other functions do nothing.
pub fn start(minimized: bool) {
    let folder = paths::logs_dir(&paths::data_root());
    let file = folder.join("ui.log");
    minimalad_performance::set_note_folder(folder);
    let (sender, lines) = channel();
    let log = Log {
        lines: Mutex::new(sender),
        file,
        begun: Instant::now(),
        step: Mutex::new(None),
        window: AtomicIsize::new(0),
    };
    if LOG.set(log).is_err() {
        return;
    }
    let _ = std::thread::Builder::new().name("log".into()).spawn(move || {
        if let Some(log) = LOG.get() {
            make_room(&log.file);
            run(log, &lines);
        }
    });
    write(format!("MinimalAD {} starts{}", minimalad_core::VERSION, if minimized { " minimized" } else { "" }));
    minimalad_toolkit::renderer::gpu::set_reporter(|text| write(text.to_owned()));
    minimalad_performance::set_reporter(write_now);
    let usual = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        // The process ends right after this, so it cannot wait for the thread.
        if let Some(log) = LOG.get() {
            append(log, &format!("crash: {info}"));
        }
        usual(info);
    }));
}

pub fn write(text: String) {
    if let Some(log) = LOG.get() {
        let _ = log.lines.lock().unwrap_or_else(PoisonError::into_inner).send(text);
    }
}

/// Returns when the line is on the disk. For what could stop the whole PC; not for the UI thread.
pub fn write_now(text: &str) {
    if let Some(log) = LOG.get() {
        append(log, text);
    }
}

/// The UI thread begins something. It counts as stuck when nothing follows for a while.
pub fn step(name: &'static str) {
    if let Some(log) = LOG.get() {
        *log.step.lock().unwrap_or_else(PoisonError::into_inner) = Some((name, Instant::now()));
        write(format!("step: {name}"));
    }
}

/// The UI thread handles messages from now on. `window` is one of its windows.
pub fn watch(window: Option<HWND>) {
    if let Some(log) = LOG.get() {
        *log.step.lock().unwrap_or_else(PoisonError::into_inner) = None;
        log.window.store(window.map_or(0, |w| w.0 as isize), SeqCst);
    }
}

fn make_room(file: &Path) {
    if let Some(folder) = file.parent() {
        let _ = std::fs::create_dir_all(folder);
    }
    if std::fs::metadata(file).is_ok_and(|m| m.len() > SIZE_LIMIT) {
        let _ = std::fs::rename(file, file.with_file_name("ui.old.log"));
    }
}

fn append(log: &Log, text: &str) {
    let Ok(mut file) = OpenOptions::new().create(true).append(true).open(&log.file) else { return };
    let time = log.begun.elapsed().as_millis();
    // One write, because a second copy of the program may use the same file.
    let line = format!("{} [{}] +{time} ms  {text}\r\n", Ticks::now().to_iso(), std::process::id());
    let _ = file.write_all(line.as_bytes());
    let _ = file.sync_data();
}

fn run(log: &Log, lines: &Receiver<String>) {
    append(log, &this_pc());
    let mut stuck: Option<Instant> = None;
    let mut sign = Instant::now();
    loop {
        if log.begun.elapsed() < SIGNS && sign.elapsed() >= SIGN_INTERVAL {
            sign = Instant::now();
            append(log, "alive");
        }
        let often = log.begun.elapsed() < START || stuck.is_some();
        match lines.recv_timeout(Duration::from_secs(if often { 1 } else { 15 })) {
            Ok(text) => append(log, &text),
            Err(RecvTimeoutError::Disconnected) => return,
            Err(RecvTimeoutError::Timeout) => match (trouble(log), stuck) {
                (Some((what, since)), None) => {
                    append(log, &format!("NOT RESPONDING: {what}"));
                    stuck = Some(since);
                }
                (None, Some(since)) => {
                    append(log, &format!("responding again after {:.1} s", since.elapsed().as_secs_f64()));
                    stuck = None;
                }
                _ => {}
            },
        }
    }
}

/// What the UI thread hangs in, and since when.
fn trouble(log: &Log) -> Option<(String, Instant)> {
    let step = *log.step.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((name, since)) = step {
        return (since.elapsed() >= PATIENCE).then(|| (format!("in step \"{name}\""), since));
    }
    let window = log.window.load(SeqCst);
    let asked = Instant::now();
    (window != 0 && !answers(HWND(window as _), PATIENCE)).then(|| ("the windows do not answer".into(), asked))
}

/// False only when the time is up. A window that is gone has nothing to answer.
fn answers(window: HWND, time: Duration) -> bool {
    // SAFETY: a message without content, to any window. The error is read right after the call.
    unsafe {
        let milliseconds = time.as_millis() as u32;
        SendMessageTimeoutW(window, WM_NULL, WPARAM(0), LPARAM(0), SMTO_NORMAL, milliseconds, None).0 != 0
            || GetLastError() != ERROR_TIMEOUT
    }
}

/// Version of Windows and the graphics drivers. From the registry, because asking the drivers could take long.
fn this_pc() -> String {
    let windows = Key::open(Hive::LocalMachine, r"SOFTWARE\Microsoft\Windows NT\CurrentVersion");
    let build = windows.as_ref().and_then(|k| k.text("CurrentBuildNumber")).unwrap_or_default();
    let mut text = format!("Windows {build}.{}", windows.and_then(|k| k.dword("UBR")).unwrap_or(0));
    for index in 0..8 {
        let Some(key) = Key::open(Hive::LocalMachine, &format!(r"{DISPLAY_ADAPTERS}\{index:04}")) else { continue };
        if let Some(name) = key.text("DriverDesc") {
            text.push_str(&format!("; {name} {}", key.text("DriverVersion").unwrap_or_default()));
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_lines_make_room() {
        let folder = std::env::temp_dir().join(format!("minimalad-ui-log-{}", std::process::id()));
        let file = folder.join("ui.log");
        make_room(&file);
        std::fs::write(&file, "short").unwrap();
        make_room(&file);
        assert!(file.exists());
        std::fs::write(&file, vec![b'x'; SIZE_LIMIT as usize + 1]).unwrap();
        make_room(&file);
        assert!(!file.exists() && folder.join("ui.old.log").exists());
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn a_step_that_takes_too_long_is_trouble() {
        let log = Log {
            lines: Mutex::new(channel().0),
            file: PathBuf::new(),
            begun: Instant::now(),
            step: Mutex::new(Some(("test", Instant::now()))),
            window: AtomicIsize::new(0),
        };
        assert!(trouble(&log).is_none());
        *log.step.lock().unwrap() = Instant::now().checked_sub(PATIENCE).map(|t| ("test", t));
        assert!(trouble(&log).unwrap().0.contains("test"));
        *log.step.lock().unwrap() = None;
        assert!(trouble(&log).is_none());
        // A window that is gone is no trouble either.
        log.window.store(0x7FFF_FFF0, SeqCst);
        assert!(trouble(&log).is_none());
    }
}
