//! Shows the windows of this crate for looking at them. Everything is kept in a temporary folder.
//!
//! `recording page [Light|Sunny|Dark] [en|fr|zh-CN] [seconds] [WIDTHxHEIGHT] [empty]` opens the page with
//! invented videos, or without any.
//! `recording overlay [theme] [language] [folder]` goes through a recording inside of a test window that covers a part
//! of the screen, and saves pictures of only this part to the folder.
//! `recording time [count]` opens the overlay over all monitors for a moment and measures it. Nothing is captured.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime};

use minimalad_core::i18n::{Language, set_language};
use minimalad_recording::{PixelRect, settings};
use minimalad_toolkit::window::{self, Kind, Place, WindowOptions, initialize};
use minimalad_toolkit::*;
use minimalad_view_recording::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Threading::{
    GR_GDIOBJECTS, GR_USEROBJECTS, GetCurrentProcess, GetGuiResources, GetPriorityClass,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::w;

struct PageWindow {
    page: RecordingPage,
}

impl View for PageWindow {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        let mut area = ui.bounds();
        let bar = area.cut_top(window::TITLE_BAR);
        ui.drag_area(bar);
        ui.caption_buttons(rect(bar.right() - 138.0, 0.0, 138.0, 32.0), ["Minimize", "Maximize", "Close"], true);
        self.page.ui(ui, area.inset_xy(20.0, 0.0));
    }
    fn wake(&mut self) {
        self.page.wake();
    }
    fn visible(&mut self, visible: bool) {
        self.page.visible(visible);
    }
    fn destroyed(&mut self) {
        window::quit(0);
    }
}

/// Something to look at below the overlay.
struct Backdrop;

impl View for Backdrop {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        let c = ui.colors;
        let mut area = ui.bounds().inset(24.0);
        ui.scene.fill(ui.bounds(), c.background);
        ui.label(area.cut_top(30.0), "Test window", TextStyle::size(20.0).weight(600), c.text);
        for (index, place) in area.columns(3, 16.0).enumerate() {
            let inside = ui.card(place, 16.0);
            ui.label(
                rect(inside.x, inside.y, inside.w, 24.0),
                format!("Card {}", index + 1),
                TextStyle::default(),
                c.text,
            );
        }
    }
}

fn pump(time: Duration) {
    let end = Instant::now() + time;
    let mut message = MSG::default();
    while Instant::now() < end {
        // SAFETY: the usual message loop.
        unsafe {
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
        std::thread::sleep(Duration::from_millis(3));
    }
}

fn own_window(class: windows::core::PCWSTR) -> Option<HWND> {
    // SAFETY: plain calls with a valid out pointer.
    unsafe {
        let hwnd = FindWindowW(class, None).ok()?;
        let mut process = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut process));
        (process == std::process::id()).then_some(hwnd)
    }
}

fn send(hwnd: HWND, message: u32, wparam: usize, x: i32, y: i32) {
    let at = (y as u16 as isize) << 16 | x as u16 as isize;
    // SAFETY: the window belongs to this thread.
    unsafe { SendMessageW(hwnd, message, Some(WPARAM(wparam)), Some(LPARAM(at))) };
}

/// Pixels of the part of the screen that the test window covers. Fails when any other program covers some of it.
fn picture(area: &PixelRect) -> Option<Vec<u8>> {
    // SAFETY: all objects are created and freed here; the buffer has the size the header describes.
    unsafe {
        for y in (area.y + 2..area.bottom()).step_by(12) {
            for x in (area.x + 2..area.right()).step_by(12) {
                let mut process = 0;
                GetWindowThreadProcessId(WindowFromPoint(POINT { x, y }), Some(&mut process));
                if process != std::process::id() {
                    return None;
                }
            }
        }
        let screen = GetDC(None);
        let dc = CreateCompatibleDC(Some(screen));
        let bitmap = CreateCompatibleBitmap(screen, area.width, area.height);
        let old = SelectObject(dc, bitmap.into());
        let _ = BitBlt(dc, 0, 0, area.width, area.height, Some(screen), area.x, area.y, SRCCOPY | CAPTUREBLT);
        SelectObject(dc, old);
        let mut info = header(area);
        let mut pixels = vec![0u8; area.width as usize * area.height as usize * 4];
        GetDIBits(dc, bitmap, 0, area.height as u32, Some(pixels.as_mut_ptr().cast()), &mut info, DIB_RGB_COLORS);
        let _ = DeleteObject(bitmap.into());
        let _ = DeleteDC(dc);
        ReleaseDC(None, screen);
        Some(pixels)
    }
}

fn header(area: &PixelRect) -> BITMAPINFO {
    BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: area.width,
            biHeight: -area.height,
            biPlanes: 1,
            biBitCount: 32,
            ..Default::default()
        },
        ..Default::default()
    }
}

fn save(area: &PixelRect, folder: &Path, name: &str) {
    let Some(pixels) = picture(area) else {
        println!("{name}: another program covers the test window, no picture");
        return;
    };
    let mut file = Vec::from(*b"BM");
    file.extend((54 + pixels.len() as u32).to_le_bytes());
    file.extend([0; 4]);
    file.extend(54u32.to_le_bytes());
    file.extend(40u32.to_le_bytes());
    file.extend(area.width.to_le_bytes());
    file.extend((-area.height).to_le_bytes());
    file.extend([1, 0, 32, 0]);
    file.extend([0; 24]);
    file.extend(pixels);
    std::fs::write(folder.join(format!("{name}.bmp")), file).unwrap();
    println!("{name}: saved");
}

fn usage(name: &str) {
    let memory = minimalad_win32::process::own_memory();
    // SAFETY: plain calls for the current process.
    let (gdi, user, class) = unsafe {
        let process = GetCurrentProcess();
        (GetGuiResources(process, GR_GDIOBJECTS), GetGuiResources(process, GR_USEROBJECTS), GetPriorityClass(process))
    };
    println!("{name}: {memory:?}, GDI {gdi}, USER {user}, priority class {class:#x}");
}

fn new_recording(options: StageOptions) -> Rc<RecordingUi> {
    let hooks = RecordingHooks {
        changed: Box::new(|| ()),
        notify: Box::new(|text, error| println!("notification (error: {error}): {text}")),
    };
    RecordingUi::with_options(hooks, options)
}

fn show_page(arguments: &[String], videos: &Path) {
    let sizes: &[u64] = if arguments.iter().any(|a| a == "empty") { &[] } else { &[12, 348, 1700, 64] };
    for (index, mb) in sizes.iter().enumerate() {
        let file = std::fs::File::create(videos.join(format!("MinimalAD_2026010{}_153012.mp4", index + 1))).unwrap();
        file.set_len(mb << 20).unwrap();
        file.set_modified(SystemTime::now() - Duration::from_secs(90_000 * index as u64)).unwrap();
    }
    let recording = new_recording(StageOptions::default());
    let host = PageHost {
        toggle: Rc::new(|| println!("toggle")),
        shortcut: Rc::new(|| Some("Ctrl+F1".into())),
        open_shortcuts: Rc::new(|| println!("shortcuts")),
    };
    let size = arguments.get(3).and_then(|s| s.split_once('x')).unwrap_or(("1040", "748"));
    let size = Size { w: size.0.parse().unwrap(), h: size.1.parse().unwrap() };
    let view = Rc::new(RefCell::new(PageWindow { page: RecordingPage::new(recording, host) }));
    let window =
        Window::open(WindowOptions { title: "Recording page".into(), size, ..Default::default() }, view).unwrap();
    let seconds = arguments.get(2).and_then(|s| s.parse().ok()).unwrap_or(600);
    pump(Duration::from_secs(seconds));
    window.close();
}

fn show_overlay(folder: &Path) {
    std::fs::create_dir_all(folder).unwrap();
    let area = PixelRect::new(120, 80, 1300, 800);
    let bounds = RECT { left: area.x, top: area.y, right: area.right(), bottom: area.bottom() };
    let options = WindowOptions {
        title: "Test window".into(),
        kind: Kind::Overlay,
        place: Place::Exact(bounds),
        topmost: true,
        no_activate: true,
        ..Default::default()
    };
    let backdrop = Window::open(options, Rc::new(RefCell::new(Backdrop))).unwrap();
    pump(Duration::from_millis(400));
    let plain = picture(&area);

    // First with windows that captures can see.
    let stage = StageOptions { screen: Some(area), capturable: true, no_activate: true };
    let recording = new_recording(stage.clone());
    let result = Rc::new(Cell::new(None));
    let kept = result.clone();
    recording.toggle(Duration::ZERO, move |path| kept.set(Some(path)));
    pump(Duration::from_millis(400));
    save(&area, folder, "1-choose");
    let hwnd = own_window(w!("MinimalAD.RecordingArea")).unwrap();
    send(hwnd, WM_LBUTTONDOWN, 1, 200, 150);
    send(hwnd, WM_MOUSEMOVE, 1, 1000, 560);
    pump(Duration::from_millis(200));
    save(&area, folder, "2-drag");
    send(hwnd, WM_LBUTTONUP, 0, 1000, 560);
    pump(Duration::from_millis(400));
    println!("after the choice: {:?}", recording.phase());
    save(&area, folder, "3-ready");
    // SAFETY: plain call.
    let below = |x: i32, y: i32| unsafe { WindowFromPoint(POINT { x: area.x + x, y: area.y + y }) };
    println!("inside goes to the program below: {}", below(400, 250) == backdrop.hwnd());
    println!("the edge goes to the frame: {}", below(600, 148) == hwnd);
    send(hwnd, WM_LBUTTONDOWN, 1, 1000, 560);
    send(hwnd, WM_MOUSEMOVE, 1, 900, 500);
    send(hwnd, WM_LBUTTONUP, 0, 900, 500);
    pump(Duration::from_millis(300));
    save(&area, folder, "4-resized");
    recording.toggle(Duration::ZERO, |_| ());
    pump(Duration::from_millis(60));
    save(&area, folder, "5-starting");
    pump(Duration::from_millis(3000));
    save(&area, folder, "6-recording");
    usage("recording");
    recording.toggle(Duration::ZERO, |_| ());
    pump(Duration::from_millis(15));
    save(&area, folder, "7-saving");
    let begun = Instant::now();
    while recording.is_active() && begun.elapsed() < Duration::from_secs(15) {
        pump(Duration::from_millis(20));
    }
    let path: Option<PathBuf> = result.take().flatten();
    let bytes = path.as_ref().and_then(|p| std::fs::metadata(p).ok()).map(|m| m.len());
    println!("finished: {}, size {bytes:?}", path.is_some());
    usage("after");

    // Then as the user gets them: nothing of them may be seen by captures.
    let recording = new_recording(StageOptions { capturable: false, ..stage });
    recording.toggle(Duration::ZERO, |_| ());
    pump(Duration::from_millis(400));
    println!("dimming is hidden from captures: {}", plain.is_some() && picture(&area) == plain);
    let hwnd = own_window(w!("MinimalAD.RecordingArea")).unwrap();
    send(hwnd, WM_LBUTTONDOWN, 1, 200, 150);
    send(hwnd, WM_LBUTTONUP, 1, 900, 560);
    pump(Duration::from_millis(400));
    println!("frame and bar are hidden from captures: {}", plain.is_some() && picture(&area) == plain);
    recording.toggle(Duration::ZERO, |_| ());
    pump(Duration::from_millis(1500));
    println!("line and bar are hidden from captures: {}", plain.is_some() && picture(&area) == plain);
    println!("finish: {}", recording.finish());
    usage("after finish");
    backdrop.close();
}

fn measure(count: usize) {
    usage("start");
    for _ in 0..count {
        let recording = new_recording(StageOptions { no_activate: true, ..Default::default() });
        recording.toggle(Duration::ZERO, |_| ());
        let begun = Instant::now();
        pump_until(|| {
            own_window(w!("MinimalAD.RecordingArea")).is_some_and(|h| {
                // SAFETY: plain call.
                unsafe { IsWindowVisible(h) }.as_bool()
            })
        });
        // SAFETY: waits for the next picture of the desktop.
        let _ = unsafe { windows::Win32::Graphics::Dwm::DwmFlush() };
        println!("visible after {:.1} ms", begun.elapsed().as_secs_f64() * 1000.0);
        pump(Duration::from_millis(150));
        usage("open");
        recording.cancel();
        pump(Duration::from_millis(300));
        usage("closed");
    }
}

/// The same for a window that the graphics card draws, and for a change of the theme.
fn measure_others() {
    for _ in 0..5 {
        let options = WindowOptions { kind: Kind::Popup, no_activate: true, ..Default::default() };
        let window = Window::open(options, Rc::new(RefCell::new(Backdrop))).unwrap();
        pump(Duration::from_millis(150));
        for _ in 0..2 {
            window.hide();
            pump(Duration::from_millis(100));
            usage("popup hidden");
            window.show();
            pump(Duration::from_millis(100));
        }
        window.close();
        pump(Duration::from_millis(100));
        usage("popup closed");
    }
    let recording = new_recording(StageOptions { no_activate: true, ..Default::default() });
    recording.toggle(Duration::ZERO, |_| ());
    pump(Duration::from_millis(200));
    for _ in 0..5 {
        recording.restyle();
        pump(Duration::from_millis(100));
        usage("restyled");
    }
    recording.cancel();
}

fn pump_until(done: impl Fn() -> bool) {
    let begun = Instant::now();
    while !done() && begun.elapsed() < Duration::from_secs(5) {
        pump(Duration::from_millis(1));
    }
}

fn main() {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let temp = std::env::temp_dir().join(format!("minimalad-recording-example-{}", std::process::id()));
    let videos = temp.join("videos");
    std::fs::create_dir_all(&videos).unwrap();
    // SAFETY: no other thread runs yet.
    unsafe { std::env::set_var("MINIMALAD_DATA_DIR", &temp) };
    settings::save_folder(&videos);
    initialize();
    let text = |index: usize| arguments.get(index).map(String::as_str).unwrap_or("");
    theme::set_theme(Theme::from_name(text(1)).unwrap_or_default());
    set_language(Language::from_code(text(2)));
    match text(0) {
        "overlay" => show_overlay(Path::new(arguments.get(3).expect("a folder for the pictures"))),
        "others" => measure_others(),
        "time" => measure(text(1).parse().unwrap_or(5)),
        _ => show_page(&arguments[1.min(arguments.len())..], &videos),
    }
    std::fs::remove_dir_all(&temp).unwrap();
}
