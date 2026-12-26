//! `startup`: time from the start of the process to its first visible window.

use std::collections::BTreeMap;
use std::sync::mpsc::channel;
use std::time::Duration;

use windows::Win32::Foundation::{HANDLE, HWND, LPARAM, RECT};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows::Win32::System::Threading::WaitForInputIdle;
use windows::Win32::UI::WindowsAndMessaging::{EnumWindows, GetWindowRect, GetWindowThreadProcessId, IsWindowVisible};
use windows::core::BOOL;

use crate::Failure;
use crate::launch::{Launched, arguments, program};
use crate::options::Options;
use crate::report::{Program, Scenario, Stats, now, save};

pub fn run(options: &Options) -> Result<(), Failure> {
    let path = program(options)?;
    let arguments = arguments(options);
    println!("Starting {} {arguments} ({} times)", path.display(), options.runs);
    let (mut visible, mut painted, mut idle) = (Vec::new(), Vec::new(), Vec::new());
    for run in 1..=options.runs {
        let launched = Launched::start(&path, &arguments, options.data.as_deref())?;
        let result = watch(&launched, options.timeout, options.min_size)?;
        println!(
            "  {run:>3}  window {:>8.1} ms  content {}  idle {}",
            result.visible_ms,
            show(result.painted_ms),
            show(result.idle_ms)
        );
        visible.push(result.visible_ms);
        painted.extend(result.painted_ms);
        idle.extend(result.idle_ms);
        drop(launched);
        // Lets Windows finish cleaning up, so that it does not slow down the next start.
        std::thread::sleep(Duration::from_millis(500));
    }
    let mut metrics = BTreeMap::new();
    for (name, values) in [("window_visible_ms", visible), ("window_painted_ms", painted), ("input_idle_ms", idle)] {
        if let Some(stats) = Stats::of(&values) {
            metrics.insert(name.to_owned(), stats);
        }
    }
    let scenario = Scenario {
        kind: "startup".into(),
        captured_utc: now(),
        arguments,
        seconds: None,
        warmup_seconds: None,
        runs: Some(options.runs),
        metrics,
        samples: Vec::new(),
    };
    save(options, Program::read(&path), scenario)
}

fn show(ms: Option<f64>) -> String {
    ms.map_or("n/a".into(), |ms| format!("{ms:>8.1} ms"))
}

struct Startup {
    visible_ms: f64,
    /// Missing when no content was recognized in time, for example in a dialog with little text.
    painted_ms: Option<f64>,
    idle_ms: Option<f64>,
}

fn watch(launched: &Launched, timeout: Duration, min_size: i32) -> Result<Startup, Failure> {
    let (sender, receiver) = channel();
    // Waits on a thread of its own, because the window can come first or later.
    let (raw, started) = (launched.process.raw().0 as usize, launched.started);
    let wait = std::thread::spawn(move || {
        // SAFETY: `watch` joins this thread before the handle can be closed.
        let code = unsafe { WaitForInputIdle(HANDLE(raw as *mut _), timeout.as_millis() as u32) };
        let _ = sender.send((code == 0).then(|| started.elapsed()));
    });
    let mut visible = None;
    while visible.is_none() && started.elapsed() < timeout && !launched.has_ended() {
        if let Some(window) = find_window(&launched.processes(), min_size) {
            visible = Some((started.elapsed(), window));
        } else {
            // Rust waits with a precise timer here, not with the 15 ms of the system clock.
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    if visible.is_none() {
        // Ends the wait of the other thread as well.
        // SAFETY: this process was started by this tool.
        let _ = unsafe { windows::Win32::System::Threading::TerminateProcess(launched.process.raw(), 0) };
    }
    let mut painted = None;
    while let Some((shown, window)) = visible
        && painted.is_none()
        && started.elapsed() < shown + Duration::from_secs(5)
    {
        if crate::painted::of_window(window).is_some_and(|c| c.has_content()) {
            painted = Some(started.elapsed());
        } else {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    let _ = wait.join();
    let idle = receiver.recv().ok().flatten();
    let (visible, _) = visible.ok_or("The program showed no window. Is another copy running already?")?;
    let ms = |d: Duration| d.as_secs_f64() * 1000.0;
    Ok(Startup { visible_ms: ms(visible), painted_ms: painted.map(ms), idle_ms: idle.map(ms) })
}

/// The first window of some size that one of the processes shows. Hidden helper windows and small ones do not count.
pub fn find_window(ids: &[u32], min_size: i32) -> Option<HWND> {
    struct Search<'a> {
        ids: &'a [u32],
        min_size: i32,
        found: Option<HWND>,
    }
    unsafe extern "system" fn visit(window: HWND, search: LPARAM) -> BOOL {
        // SAFETY: `search` is the structure below, which outlives the enumeration.
        let search = unsafe { &mut *(search.0 as *mut Search) };
        let (mut owner, mut rect, mut cloaked) = (0u32, RECT::default(), 0u32);
        // SAFETY: all outputs are valid and have the size that is passed.
        let fits = unsafe {
            GetWindowThreadProcessId(window, Some(&mut owner));
            search.ids.contains(&owner)
                && IsWindowVisible(window).as_bool()
                && GetWindowRect(window, &mut rect).is_ok()
                && rect.right - rect.left >= search.min_size
                && rect.bottom - rect.top >= search.min_size
                && (DwmGetWindowAttribute(window, DWMWA_CLOAKED, (&raw mut cloaked).cast(), 4).is_err() || cloaked == 0)
        };
        if fits {
            search.found = Some(window);
        }
        (!fits).into()
    }
    let mut search = Search { ids, min_size, found: None };
    // SAFETY: the callback only runs during this call. Stopping early is reported as an error.
    let _ = unsafe { EnumWindows(Some(visit), LPARAM(&raw mut search as isize)) };
    search.found
}
