//! Drives the real windows, off the screen, with the messages Windows would send. Screen, clipboard and settings are
//! artificial.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use minimalad_capture::screen::WindowArea;
use minimalad_capture::{Bitmap, CaptureError, FolderKind, MonitorArea, PixelRect, PixelRows, ScreenCapture, Settings};
use minimalad_toolkit::window::{Kind, Place, initialize};
use minimalad_toolkit::*;
use minimalad_view_capture::*;
use minimalad_win32::user_settings::UserSettings;
use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

const AWAY: (i32, i32) = (-30000, -30000);
const WINDOW: PixelRect = PixelRect { x: 100, y: 80, width: 300, height: 200 };

struct Test {
    ui: Rc<CaptureUi>,
    settings: Settings,
    copied: Arc<Mutex<Vec<Bitmap>>>,
    texts: Arc<Mutex<Vec<String>>>,
    fails: Arc<AtomicBool>,
    notes: Rc<RefCell<Vec<String>>>,
    folder: PathBuf,
}

fn pump(time: Duration) {
    let end = Instant::now() + time;
    loop {
        let mut message = MSG::default();
        // SAFETY: handles the queue of this thread.
        unsafe {
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&message);
            }
        }
        if Instant::now() >= end {
            return;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn until(what: &str, mut done: impl FnMut() -> bool) {
    let begun = Instant::now();
    while !done() {
        assert!(begun.elapsed() < Duration::from_secs(20), "{what} takes too long");
        pump(Duration::from_millis(5));
    }
}

fn send(window: &Window, message: u32, wparam: usize, x: i32, y: i32) {
    let at = (y as u16 as isize) << 16 | x as u16 as isize;
    // SAFETY: the window belongs to this thread.
    unsafe { SendMessageW(window.hwnd(), message, Some(WPARAM(wparam)), Some(LPARAM(at))) };
    pump(Duration::ZERO);
}

fn drag(window: &Window, points: &[(i32, i32)]) {
    let (first, last) = (points[0], points[points.len() - 1]);
    send(window, WM_MOUSEMOVE, 0, first.0, first.1);
    send(window, WM_LBUTTONDOWN, 1, first.0, first.1);
    for p in points {
        send(window, WM_MOUSEMOVE, 1, p.0, p.1);
    }
    send(window, WM_LBUTTONUP, 0, last.0, last.1);
    // Not the first half of a double click.
    pump(Duration::from_millis(20));
}

fn key(window: &Window, key: VIRTUAL_KEY, ctrl: bool) {
    let set = |down: u8| {
        let mut keys = [0u8; 256];
        keys[VK_CONTROL.0 as usize] = down;
        // SAFETY: changes the keyboard state of this thread only.
        unsafe { SetKeyboardState(&keys) }.unwrap();
    };
    set(if ctrl { 0x80 } else { 0 });
    // Without handling other messages, which would bring the real state back.
    // SAFETY: the window belongs to this thread.
    unsafe { SendMessageW(window.hwnd(), WM_KEYDOWN, Some(WPARAM(key.0.into())), Some(LPARAM(0))) };
    set(0);
    pump(Duration::from_millis(5));
}

fn find(window: &Window, name: &str) -> Option<Node> {
    window.nodes().iter().find(|n| n.role != Role::Text && n.name.starts_with(name)).cloned()
}

fn press(window: &Window, name: &str) {
    // What the last click opened appears with the next frame, which can be late on a busy PC.
    until(name, || find(window, name).is_some());
    let node = find(window, name).unwrap();
    let (c, scale) = (node.rect.center(), window.scale());
    drag(window, &[((c.x * scale) as i32, (c.y * scale) as i32)]);
}

/// Every pixel tells where it is.
fn screen() -> Bitmap {
    let pixels = (0..800 * 600).map(|i: u32| 0xFF00_0000 | (i % 800 / 4) << 16 | (i / 800 / 4) << 8 | 0x40);
    Bitmap::new(800, 600, pixels.collect()).unwrap()
}

impl Test {
    fn new() -> Self {
        initialize();
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let folder = std::env::temp_dir().join(format!("minimalad-view-capture-{}-{number}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let bounds = PixelRect::new(AWAY.0, AWAY.1, 800, 600);
        let shot = ScreenCapture::new(screen(), bounds, &[MonitorArea { bounds, scale: 1.0 }]);
        let settings = Settings::at(UserSettings::File(folder.join("settings.json")));
        let (copied, texts) = (Arc::<Mutex<Vec<Bitmap>>>::default(), Arc::<Mutex<Vec<String>>>::default());
        let fails = Arc::new(AtomicBool::new(false));
        let mut services = Services::real();
        services.settings = settings.clone();
        services.take = Arc::new(move || Ok(shot.clone()));
        let on_screen = PixelRect::new(AWAY.0 + WINDOW.x, AWAY.1 + WINDOW.y, WINDOW.width, WINDOW.height);
        services.active_window = Arc::new(move || Some(on_screen));
        services.windows = Arc::new(move || vec![WindowArea { handle: 1, bounds: on_screen }]);
        services.cursor = Arc::new(|| (AWAY.0 + 400, AWAY.1 + 300));
        services.copy_image = {
            let (copied, fails) = (copied.clone(), fails.clone());
            Arc::new(move |_, picture: &dyn PixelRows| {
                if fails.load(Ordering::Relaxed) {
                    return Err(CaptureError::OutOfMemory);
                }
                let mut pixels = vec![0; picture.width() * picture.height()];
                picture.copy_rows(0, picture.height(), &mut pixels)?;
                copied.lock().unwrap().push(Bitmap::new(picture.width(), picture.height(), pixels)?);
                Ok(())
            })
        };
        services.copy_text = {
            let texts = texts.clone();
            Arc::new(move |_, text| {
                texts.lock().unwrap().push(text.to_string());
                Ok(())
            })
        };
        services.register_hotkeys = false;
        services.hidden_place = Some(AWAY);
        let notes = Rc::<RefCell<Vec<String>>>::default();
        let told = notes.clone();
        let hooks = CaptureHooks {
            notify: Box::new(move |text| told.borrow_mut().push(text.to_string())),
            record: Box::new(|| ()),
        };
        let ui = CaptureUi::with_services(hooks, services).unwrap();
        Self { ui, settings, copied, texts, fails, notes, folder }
    }

    fn start(&self, kind: CaptureKind) -> (Window, Rc<Cell<bool>>) {
        let done = Rc::new(Cell::new(false));
        let is_done = done.clone();
        self.ui.start(kind, Duration::ZERO, move || is_done.set(true));
        pump(Duration::from_millis(20));
        let window = self.ui.open_windows()[0].clone();
        // The graphics device may still be loading.
        until("the overlay", || window.is_visible());
        (window, done)
    }

    fn copy(&self, window: &Window) -> Bitmap {
        let before = self.copied.lock().unwrap().len();
        key(window, VK_RETURN, false);
        until("the copy", || self.copied.lock().unwrap().len() > before && !self.ui.is_active());
        self.copied.lock().unwrap().last().unwrap().clone()
    }
}

impl Drop for Test {
    fn drop(&mut self) {
        self.ui.close_all();
        pump(Duration::from_millis(10));
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}

#[test]
fn a_dragged_area_is_copied_exactly() {
    let t = Test::new();
    let (w, done) = t.start(CaptureKind::Area);
    drag(&w, &[(500, 300), (560, 400), (640, 420)]);
    assert!(!done.get());
    let picture = t.copy(&w);
    assert_eq!((picture.width(), picture.height()), (140, 120));
    assert_eq!(picture.row(0)[0], screen().row(300)[500]);
    assert_eq!(picture.row(119)[139], screen().row(419)[639]);
    assert!(done.get() && !w.is_open());
}

#[test]
fn windows_are_proposed_and_selections_change() {
    let t = Test::new();
    // A click takes the window below the pointer.
    let (w, _) = t.start(CaptureKind::Area);
    drag(&w, &[(200, 150)]);
    // Now it can be moved, resized and nudged. Elsewhere, or it would be a double click, which copies.
    drag(&w, &[(300, 200), (330, 210)]);
    drag(&w, &[(430, 290), (450, 300)]);
    key(&w, VK_LEFT, false);
    let picture = t.copy(&w);
    assert_eq!((picture.width(), picture.height()), (320, 210));
    assert_eq!(picture.row(0)[0], screen().row(90)[129]);

    // In the proposal for the active window, dragging starts a new selection. A click leaves it alone.
    let (w, _) = t.start(CaptureKind::Window);
    drag(&w, &[(200, 150)]);
    let picture = t.copy(&w);
    assert_eq!((picture.width(), picture.height()), (300, 200));
    let (w, _) = t.start(CaptureKind::Window);
    drag(&w, &[(200, 150), (250, 180)]);
    assert_eq!(t.copy(&w).width(), 50);

    let (w, _) = t.start(CaptureKind::FullScreen);
    assert_eq!(t.copy(&w).height(), 600);
}

#[test]
fn annotations_are_drawn_undone_and_cancelled() {
    let t = Test::new();
    let (w, done) = t.start(CaptureKind::Area);
    drag(&w, &[(100, 100), (300, 200), (500, 400)]);
    press(&w, "Mosaic and");
    press(&w, "Solid rectangle");
    drag(&w, &[(150, 150), (200, 200), (250, 250)]);
    press(&w, "Pencil");
    drag(&w, &[(300, 300), (350, 350), (400, 300)]);
    assert!(!find(&w, "Scrolling screenshot").is_some_and(|n| n.enabled), "annotations would be lost");
    key(&w, VK_Z, true);
    press(&w, "Text");
    drag(&w, &[(300, 200)]);
    for unit in "MMMM".encode_utf16() {
        send(&w, WM_CHAR, unit.into(), 0, 0);
    }
    // Leaves the text box, then the tool. Escape does not close the overlay yet.
    key(&w, VK_ESCAPE, false);
    key(&w, VK_ESCAPE, false);
    assert!(w.is_open());
    let picture = t.copy(&w);
    let plain = screen();
    let changed = |x: usize, y: usize| picture.row(y - 100)[x - 100] != plain.row(y)[x];
    assert!(changed(200, 200), "the rectangle");
    assert!(!changed(350, 350), "the pencil line was undone");
    let text = (300..400).any(|x| (180..220).any(|y| changed(x, y)));
    assert!(!text, "the text was cancelled");
    assert!(done.get());

    let (w, done) = t.start(CaptureKind::Area);
    key(&w, VK_ESCAPE, false);
    until("closing", || done.get());
    assert!(!w.is_open() && t.notes.borrow().is_empty());
}

#[test]
fn every_point_of_a_fast_stroke_counts() {
    let t = Test::new();
    let (w, _) = t.start(CaptureKind::FullScreen);
    press(&w, "Pencil");
    send(&w, WM_LBUTTONDOWN, 1, 100, 100);
    for (x, y) in [(200, 300), (300, 100), (400, 300)] {
        let at = LPARAM((y << 16) | x);
        // Without a frame in between.
        // SAFETY: the window belongs to this thread.
        unsafe { SendMessageW(w.hwnd(), WM_MOUSEMOVE, Some(WPARAM(1)), Some(at)) };
    }
    send(&w, WM_LBUTTONUP, 0, 400, 300);
    let picture = t.copy(&w);
    assert_ne!(picture.row(296)[200], screen().row(296)[200]);
    assert_ne!(picture.row(104)[300], screen().row(104)[300]);
}

#[test]
fn a_failed_copy_keeps_the_picture() {
    let t = Test::new();
    t.fails.store(true, Ordering::Relaxed);
    let (w, done) = t.start(CaptureKind::FullScreen);
    key(&w, VK_RETURN, false);
    until("hiding", || w.is_visible());
    pump(Duration::from_millis(100));
    until("the return", || w.is_visible());
    assert!(!done.get());
    t.fails.store(false, Ordering::Relaxed);
    assert_eq!(t.copy(&w).width(), 800);
}

#[test]
fn picked_colors_are_copied_and_pins_stay() {
    let t = Test::new();
    let (w, done) = t.start(CaptureKind::Window);
    press(&w, "Color picker");
    drag(&w, &[(400, 200)]);
    assert_eq!(*t.texts.lock().unwrap(), ["#643240"]);
    press(&w, "Pin to screen");
    until("the pin", || done.get() && t.ui.open_windows().len() == 1);
    let pin = t.ui.open_windows()[0].clone();
    let b = pin.bounds();
    assert_eq!((b.left, b.top, b.right - b.left), (AWAY.0 + 99, AWAY.1 + 79, 302));
    key(&pin, VK_ADD, false);
    let zoomed = pin.bounds();
    assert_eq!(zoomed.right - zoomed.left, 332);
    assert!(((zoomed.left + zoomed.right) - (b.left + b.right)).abs() <= 2, "around the middle");
    key(&pin, VK_ESCAPE, false);
    assert!(!pin.is_open());
}

#[test]
fn a_second_start_does_not_replace_the_first() {
    let t = Test::new();
    let (w, _) = t.start(CaptureKind::Area);
    let (same, done) = t.start(CaptureKind::FullScreen);
    assert!(done.get() && same.hwnd() == w.hwnd() && w.is_open());
}

#[derive(Default)]
struct Field {
    value: Option<Hotkey>,
    last: HotkeyResponse,
    changes: u32,
}

impl View for Field {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        let r = hotkey_field(ui, "field", rect(10.0, 10.0, 250.0, 32.0), "Shortcut", &mut self.value, true);
        self.changes += u32::from(r.changed);
        if r.changed || r.refused || !r.recording {
            self.last = r;
        }
    }
}

#[test]
fn hotkey_fields_record_and_clear() {
    initialize();
    let field = Rc::new(RefCell::new(Field::default()));
    let options = WindowOptions {
        kind: Kind::Popup,
        size: Size { w: 300.0, h: 60.0 },
        place: Place::At(AWAY.0, AWAY.1),
        software: true,
        no_activate: true,
        ..Default::default()
    };
    let w = Window::open(options, field.clone()).unwrap();
    let heard = Rc::<RefCell<Vec<bool>>>::default();
    let listener = heard.clone();
    on_hotkey_recording(move |on| listener.borrow_mut().push(on));
    send(&w, WM_ACTIVATE, 1, 0, 0);
    press(&w, "Shortcut");
    assert!(is_recording_hotkey());
    key(&w, VK_A, false);
    assert!(field.borrow().last.refused && field.borrow().value.is_none());
    key(&w, VK_A, true);
    assert_eq!(field.borrow().value, Some(Hotkey { modifiers: 2, key: VK_A.0 }));
    key(&w, VK_F9, false);
    assert_eq!(field.borrow().value, Some(Hotkey { modifiers: 0, key: VK_F9.0 }));
    // Windows reports this key only when it goes up.
    send(&w, WM_KEYUP, VK_SNAPSHOT.0.into(), 0, 0);
    assert_eq!(field.borrow().value, Some(Hotkey { modifiers: 0, key: VK_SNAPSHOT.0 }));
    press(&w, "Remove the shortcut");
    assert_eq!((field.borrow().value, field.borrow().changes), (None, 4));
    // The field disappears together with the window.
    w.close();
    until("the end of the recording", || !is_recording_hotkey());
    pump(Duration::from_millis(20));
    let heard = heard.borrow();
    assert_eq!((heard.first(), heard.last()), (Some(&true), Some(&false)));
}

#[test]
fn settings_are_checked_and_saved() {
    let t = Test::new();
    t.ui.open_settings(None);
    pump(Duration::from_millis(50));
    let w = t.ui.open_windows()[0].clone();
    send(&w, WM_ACTIVATE, 1, 0, 0);
    press(&w, "Screenshot shortcut");
    key(&w, VK_F1, true);
    press(&w, "Save");
    assert!(w.is_open(), "both shortcuts are the same");
    press(&w, "Screenshot shortcut");
    key(&w, VK_F8, false);
    press(&w, "Select the active window");
    press(&w, "Save");
    assert!(!w.is_open());
    assert_eq!(t.settings.hotkey(HotkeyKind::Screenshot), Hotkey { modifiers: 0, key: VK_F8.0 });
    assert_eq!(t.ui.hotkey_texts().0.as_deref(), Some("F8"));
    assert!(!t.settings.selects_window());

    // On the page, changes apply at once.
    let folder = t.folder.join("missing");
    t.settings.save_folder(FolderKind::Screenshots, &folder);
    struct Host(ScreenshotPage);
    impl View for Host {
        fn ui(&mut self, ui: &mut Ui<'_>) {
            let area = ui.bounds();
            self.0.ui(ui, area);
        }
    }
    let kinds = Rc::<RefCell<Vec<CaptureKind>>>::default();
    let asked = kinds.clone();
    let host = ScreenshotPageHost { capture: Rc::new(move |kind| asked.borrow_mut().push(kind)) };
    let options = WindowOptions {
        kind: Kind::Popup,
        size: Size { w: 1000.0, h: 900.0 },
        place: Place::At(AWAY.0, AWAY.1),
        software: true,
        no_activate: true,
        ..Default::default()
    };
    let page = Window::open(options, Rc::new(RefCell::new(Host(t.ui.page(host).unwrap())))).unwrap();
    pump(Duration::from_millis(100));
    press(&page, "Scrolling Screenshot");
    assert_eq!(*kinds.borrow(), [CaptureKind::Scrolling]);
    press(&page, "Use F1");
    assert_eq!(t.settings.hotkey(HotkeyKind::Screenshot), HotkeyKind::Screenshot.default_value());
    press(&page, "Screenshots: Use desktop");
    assert_ne!(t.settings.chosen_folder(FolderKind::Screenshots), folder);
    page.close();
}
