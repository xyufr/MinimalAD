//! `open-close` and `overlay`: the same action many times in one process. Shows its delay, and whether anything is
//! left behind each time.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM, RECT, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::BOOL;

use crate::launch::{Launched, arguments, program};
use crate::options::Options;
use crate::report::{Program, Scenario, Stats, now, save};
use crate::sample::take;
use crate::startup::find_window;
use crate::{Failure, painted};

/// Hidden window that gets the messages of the notification area, and its message number: the native version, then
/// Windows Forms, which the C# version uses.
const TRAYS: [(&str, u32); 2] = [("MinimalAD.Tray", WM_APP + 10), ("WindowsForms10.", WM_USER + 1024)];

/// Opens the main window from the tray icon and closes it again.
pub fn open_close(options: &Options) -> Result<(), Failure> {
    run(options, false, open_from_tray, |window| {
        // SAFETY: plain message to a window of the program that this tool started.
        unsafe { PostMessageW(Some(window), WM_CLOSE, WPARAM(0), LPARAM(0)) }.map_err(Into::into)
    })
}

/// Presses the hotkey for a screenshot and leaves the overlay with Escape. The picture is never read or saved.
pub fn overlay(options: &Options) -> Result<(), Failure> {
    run(options, true, |_| press(VK_F1), |_| press(VK_ESCAPE))
}

fn run(
    options: &Options,
    whole_screen: bool,
    open: fn(&Launched) -> Result<(), Failure>,
    close: fn(HWND) -> Result<(), Failure>,
) -> Result<(), Failure> {
    let path = program(options)?;
    let arguments = arguments(options);
    println!("Starting {} {arguments} ({} cycles)", path.display(), options.runs);
    let launched = Launched::start(&path, &arguments, options.data.as_deref())?;
    std::thread::sleep(Duration::from_secs(options.warmup.into()));
    let mut values = BTreeMap::<&str, Vec<f64>>::new();
    let ended = "The program ended.";
    for cycle in 0..=options.runs {
        if cycle > 0 {
            let before = painted::read(screen());
            let start = Instant::now();
            open(&launched)?;
            let window = wait(&launched, options, true)?.ok_or("The window did not open.")?;
            values.entry("open_ms").or_default().push(start.elapsed().as_secs_f64() * 1000.0);
            while start.elapsed() < options.timeout {
                // An overlay shows the same picture as before, but darker.
                let done = match (&before, whole_screen) {
                    (Some(before), true) => painted::read(screen()).is_some_and(|c| c.differs_from(before)),
                    _ => painted::of_window(window).is_some_and(|c| c.has_content()),
                };
                if done {
                    values.entry("painted_ms").or_default().push(start.elapsed().as_secs_f64() * 1000.0);
                    break;
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            std::thread::sleep(options.interval);
            close(window)?;
            wait(&launched, options, false)?;
            std::thread::sleep(options.interval);
        }
        // The first and the last value show the difference over all cycles.
        if cycle % 10 == 0 || cycle == options.runs {
            // Both versions free memory a few seconds after the window is gone.
            std::thread::sleep(Duration::from_secs(options.warmup.into()));
            let (sample, _) = take(&launched.processes()).ok_or(ended)?;
            println!(
                "  {cycle:>4}  private {:>6.1} MB  handles {:>5}  GDI {:>4}  USER {:>4}",
                sample.private_bytes as f64 / 1048576.0,
                sample.handles,
                sample.gdi_objects,
                sample.user_objects
            );
            for (name, value) in [
                ("private_bytes", sample.private_bytes as f64),
                ("handles", sample.handles.into()),
                ("gdi_objects", sample.gdi_objects.into()),
                ("user_objects", sample.user_objects.into()),
            ] {
                values.entry(name).or_default().push(value);
            }
        }
    }
    drop(launched);
    let metrics: BTreeMap<_, _> =
        values.iter().filter_map(|(name, values)| Some(((*name).to_owned(), Stats::of(values)?))).collect();
    for (name, open) in metrics.iter().filter(|(name, _)| name.ends_with("_ms")) {
        println!("  {name}: first {:.0} ms, p50 {:.0} ms, p95 {:.0} ms", open.first, open.p50, open.p95);
    }
    let scenario = Scenario {
        kind: "cycles".into(),
        captured_utc: now(),
        arguments,
        seconds: None,
        warmup_seconds: Some(options.warmup),
        runs: Some(options.runs),
        metrics,
        samples: Vec::new(),
    };
    save(options, Program::read(&path), scenario)
}

/// The primary screen.
fn screen() -> RECT {
    // SAFETY: plain calls.
    unsafe { RECT { left: 0, top: 0, right: GetSystemMetrics(SM_CXSCREEN), bottom: GetSystemMetrics(SM_CYSCREEN) } }
}

/// Waits until a large window is there, or gone.
fn wait(launched: &Launched, options: &Options, there: bool) -> Result<Option<HWND>, Failure> {
    let start = Instant::now();
    while start.elapsed() < options.timeout {
        if launched.has_ended() {
            return Err("The program ended.".into());
        }
        let window = find_window(&launched.processes(), options.min_size);
        if window.is_some() == there {
            return Ok(window);
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    Err(if there { "The window did not open." } else { "The window did not close." }.into())
}

fn open_from_tray(launched: &Launched) -> Result<(), Failure> {
    struct Search {
        ids: Vec<u32>,
        sent: bool,
    }
    unsafe extern "system" fn visit(window: HWND, search: LPARAM) -> BOOL {
        // SAFETY: `search` is the structure below, which outlives the enumeration, and the buffer is valid.
        unsafe {
            let search = &mut *(search.0 as *mut Search);
            let (mut owner, mut name) = (0, [0u16; 128]);
            GetWindowThreadProcessId(window, Some(&mut owner));
            let length = GetClassNameW(window, &mut name) as usize;
            let name = String::from_utf16_lossy(&name[..length]);
            if search.ids.contains(&owner)
                && let Some((_, message)) = TRAYS.iter().find(|(class, _)| name.starts_with(class))
            {
                search.sent |=
                    PostMessageW(Some(window), *message, WPARAM(0), LPARAM(WM_LBUTTONDBLCLK as isize)).is_ok();
            }
        }
        true.into()
    }
    let mut search = Search { ids: launched.processes(), sent: false };
    // SAFETY: the callback only runs during this call.
    unsafe { EnumWindows(Some(visit), LPARAM(&raw mut search as isize)) }?;
    if search.sent { Ok(()) } else { Err("The program has no tray icon.".into()) }
}

fn press(key: VIRTUAL_KEY) -> Result<(), Failure> {
    let input = |flags| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: key, dwFlags: flags, ..Default::default() } },
    };
    let both = [input(KEYBD_EVENT_FLAGS(0)), input(KEYEVENTF_KEYUP)];
    // SAFETY: the array is valid and its element size is passed.
    let sent = unsafe { SendInput(&both, size_of::<INPUT>() as i32) };
    if sent == 2 { Ok(()) } else { Err("Windows does not accept keys now. Is the PC locked?".into()) }
}
