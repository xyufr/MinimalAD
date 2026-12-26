//! The windows of a recording, driven by the messages Windows would send. They stay inside of a small area, never take
//! the keyboard, and nothing is recorded.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use minimalad_recording::{FrameRate, MouseEffect, PixelRect, Recorder, RecordingOptions, settings};
use minimalad_toolkit::window::initialize;
use minimalad_view_recording::*;
use windows::Win32::Foundation::*;
use windows::Win32::System::Threading::{GetCurrentProcess, GetPriorityClass};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, w};

const STAGE: PCWSTR = w!("MinimalAD.RecordingArea");

fn pump(time: Duration) {
    let end = Instant::now() + time;
    let mut message = MSG::default();
    while Instant::now() < end {
        // SAFETY: the usual message loop.
        unsafe {
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&message);
            }
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn stage() -> Option<HWND> {
    // SAFETY: plain calls with a valid out pointer.
    unsafe {
        let hwnd = FindWindowW(STAGE, None).ok()?;
        let mut process = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut process));
        (process == std::process::id()).then_some(hwnd)
    }
}

fn send(message: u32, wparam: usize, x: i32, y: i32) {
    let at = (y as u16 as isize) << 16 | x as u16 as isize;
    // SAFETY: the window belongs to this thread.
    unsafe { SendMessageW(stage().unwrap(), message, Some(WPARAM(wparam)), Some(LPARAM(at))) };
}

#[test]
fn chooses_and_adjusts_an_area_without_recording() {
    let folder = std::env::temp_dir().join(format!("minimalad-view-recording-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    // SAFETY: the only test of this program, so no other thread reads the environment.
    unsafe { std::env::set_var("MINIMALAD_DATA_DIR", &folder) };
    settings::save_folder(&folder);
    initialize();

    let phases = Rc::new(RefCell::new(Vec::new()));
    let this: Rc<RefCell<std::rc::Weak<RecordingUi>>> = Rc::default();
    let (kept, source) = (phases.clone(), this.clone());
    let hooks = RecordingHooks {
        changed: Box::new(move || {
            if let Some(ui) = source.borrow().upgrade() {
                kept.borrow_mut().push(ui.phase());
            }
        }),
        notify: Box::new(|text, _| panic!("{text}")),
    };
    let screen = PixelRect::new(0, 0, 700, 500);
    let ui =
        RecordingUi::with_options(hooks, StageOptions { screen: Some(screen), no_activate: true, capturable: false });
    *this.borrow_mut() = Rc::downgrade(&ui);

    let ended = Rc::new(Cell::new(0));
    let count = |ended: &Rc<Cell<i32>>| {
        let ended = ended.clone();
        move |path: Option<std::path::PathBuf>| {
            assert!(path.is_none());
            ended.set(ended.get() + 1);
        }
    };

    // Canceled before the overlay appears.
    assert!(ui.toggle(Duration::from_millis(50), count(&ended)));
    assert!(ui.is_active());
    ui.cancel();
    pump(Duration::from_millis(120));
    assert!(stage().is_none(), "the timer of the canceled attempt has no effect");
    assert_eq!(ended.get(), 1);

    // Too small first, then a good area.
    assert!(ui.toggle(Duration::ZERO, count(&ended)));
    pump(Duration::from_millis(150));
    send(WM_LBUTTONDOWN, 1, 10, 10);
    send(WM_LBUTTONUP, 0, 40, 40);
    assert_eq!(ui.phase(), Phase::Choosing);
    send(WM_LBUTTONDOWN, 1, 100, 60);
    send(WM_MOUSEMOVE, 1, 400, 260);
    send(WM_LBUTTONUP, 0, 400, 260);
    assert_eq!(ui.phase(), Phase::Ready);
    assert!(!ui.is_recording());
    pump(Duration::from_millis(100));
    assert!(ui.elapsed().is_none());

    // The keyboard moves the frame; a change of the theme or language keeps everything open.
    send(WM_KEYDOWN, VK_RIGHT.0.into(), 0, 0);
    ui.restyle();
    pump(Duration::from_millis(50));
    let mut title = [0u16; 200];
    // SAFETY: the buffer is passed with its size.
    let length = unsafe { GetWindowTextW(stage().unwrap(), &mut title) };
    assert!(length > 0, "screen readers have something to say");

    send(WM_KEYDOWN, VK_ESCAPE.0.into(), 0, 0);
    assert_eq!(ui.phase(), Phase::Idle);
    assert_eq!(ended.get(), 2);
    assert!(stage().is_none());

    // Leaving the program in the middle of it.
    assert!(ui.toggle(Duration::ZERO, |_| panic!("not called when the program ends")));
    pump(Duration::from_millis(150));
    assert!(ui.finish());
    assert!(!ui.is_active() && stage().is_none());

    ui.set_frame_rate(FrameRate::Fps60);
    ui.set_sound(false);
    ui.set_mouse_effect(MouseEffect::Lens);
    assert_eq!(settings::load_frame_rate(), FrameRate::Fps60);
    assert!(!settings::load_sound());
    assert_eq!(settings::load_mouse_effect(), MouseEffect::Lens);

    // The recording of a file that cannot be written fails before the first picture. The process is as before then.
    // SAFETY: only reads a value of this process.
    let class = || unsafe { GetPriorityClass(GetCurrentProcess()) };
    let before = class();
    let options = RecordingOptions::new(PixelRect::new(0, 0, 100, 100), folder.join("missing").join("video.mp4"));
    let recorder = Recorder::start(options).unwrap();
    assert!(recorder.wait(Duration::from_secs(20)).expect("a result").is_err());
    assert_eq!(class(), before);

    use Phase::*;
    assert_eq!(*phases.borrow(), [Choosing, Idle, Choosing, Ready, Idle, Choosing, Idle]);
    assert_eq!(std::fs::read_dir(&folder).unwrap().filter(|e| e.as_ref().unwrap().path().is_file()).count(), 0);
    drop(ui);
    std::fs::remove_dir_all(&folder).unwrap();
}
