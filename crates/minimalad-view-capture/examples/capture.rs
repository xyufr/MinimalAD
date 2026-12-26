//! Shows the windows of this crate for looking at them. The screen, the clipboard and the settings are artificial, and
//! all windows stay off the screen.
//!
//! `capture pictures <folder> [Light|Sunny|Dark] [en|fr|zh-CN] [part of a name]` drives every window and saves pictures
//! of them. `MINIMALAD_DPI=144` simulates another scale.
//! `capture show [theme] [language]` opens an overlay of 1600x1000 on the screen for ten seconds.
//! `capture time [cycles]` measures the real way over all monitors: the time until the overlay is visible, frames
//! while dragging, and memory. The picture of the screen is dropped at once.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use minimalad_capture::scroll::ScrollHost;
use minimalad_capture::{Bitmap, CaptureError, MonitorArea, PixelRect, ScreenCapture, Settings, output, screen};
use minimalad_core::i18n::{Language, set_language};
use minimalad_toolkit::window::{Kind, Place, initialize};
use minimalad_toolkit::*;
use minimalad_view_capture::*;
use minimalad_win32::user_settings::UserSettings;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

const AWAY: (i32, i32) = (-30000, -30000);

/// An invented program to take screenshots of.
struct Desktop;

impl View for Desktop {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        let all = ui.bounds();
        ui.scene.fill(all, Color::rgb(0x3A6EA5));
        let page = rect(all.w * 0.1, all.h * 0.12, all.w * 0.62, all.h * 0.7);
        ui.scene.rounded(page, 8.0, Color::WHITE, None);
        ui.scene.fill(rect(page.x, page.y, page.w, 34.0), Color::rgb(0xE8ECF2));
        ui.label(rect(page.x + 14.0, page.y, 400.0, 34.0), "Test page", TextStyle::size(14.0), Color::BLACK);
        let mut y = page.y + 60.0;
        while y < page.bottom() - 30.0 {
            let i = ((y - page.y) / 26.0) as u32;
            let text = format!("Line {i}: the quick brown fox jumps over the lazy dog, number {}", i * 7919 % 1000);
            ui.label(rect(page.x + 30.0, y, page.w - 60.0, 22.0), text, TextStyle::size(15.0), Color::rgb(0x202020));
            y += 26.0;
        }
        let small = rect(all.w * 0.66, all.h * 0.3, all.w * 0.25, all.h * 0.4);
        ui.scene.rounded(small, 8.0, Color::rgb(0xFFF3D6), None);
        for i in 0..5 {
            let color = [0xE5484D, 0x30A46C, 0x3285FF, 0xF5A524, 0x8E4EC6][i];
            ui.scene.ellipse(
                rect(small.x + 30.0 + 50.0 * i as f32, small.y + 40.0, 36.0, 36.0),
                Color::rgb(color),
                None,
            );
        }
    }
}

/// Scrolls through a long invented page.
struct LongPage {
    at: usize,
    rows: usize,
    begun: Instant,
}

impl ScrollHost for LongPage {
    fn capture(&mut self, area: PixelRect, pixels: &mut Vec<u32>) -> Result<(), CaptureError> {
        let (w, h) = (area.width as usize, area.height as usize);
        let at = self.at;
        pixels.clear();
        pixels.extend((0..w * h).map(|i| {
            let (x, y) = (i % w, i / w + at);
            let (line, within) = (y / 24, y % 24);
            let width = 60 + (line * 7919) % (w - 80).max(1);
            let ink =
                (5..17).contains(&within) && x > 20 && x < width && (x * 31 + line * 17 + within / 3 * 7) % 11 < 6;
            if ink { 0xFF20_2830 } else { 0xFFFF_FFFFu32 }
        }));
        Ok(())
    }
    fn turn_wheel(&mut self, delta: i32) {
        let to = self.at as i64 - i64::from(delta) * 100 / 120;
        self.at = (to.max(0) as usize).min(self.rows);
    }
    fn cursor(&mut self) -> (i32, i32) {
        (AWAY.0 + 400, AWAY.1 + 300)
    }
    fn move_cursor(&mut self, _: i32, _: i32) {}
    fn activate_window_at(&mut self, _: i32, _: i32) {}
    fn wait(&mut self, time: Duration) {
        std::thread::sleep(time.min(Duration::from_millis(30)));
    }
    fn now(&mut self) -> Duration {
        self.begun.elapsed()
    }
}

fn pump(time: Duration) {
    let end = Instant::now() + time;
    loop {
        let mut message = MSG::default();
        // SAFETY: the usual message loop.
        unsafe {
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
        if Instant::now() >= end {
            return;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn wait() {
    pump(Duration::from_millis(120));
}

fn send(window: &Window, message: u32, wparam: usize, x: i32, y: i32) {
    let at = (y as u16 as isize) << 16 | x as u16 as isize;
    // SAFETY: the window belongs to this thread.
    unsafe { SendMessageW(window.hwnd(), message, Some(WPARAM(wparam)), Some(LPARAM(at))) };
}

fn drag(window: &Window, points: &[(i32, i32)]) {
    let (first, last) = (points[0], points[points.len() - 1]);
    send(window, WM_MOUSEMOVE, 0, first.0, first.1);
    send(window, WM_LBUTTONDOWN, 1, first.0, first.1);
    for p in points {
        send(window, WM_MOUSEMOVE, 1, p.0, p.1);
        pump(Duration::from_millis(4));
    }
    send(window, WM_LBUTTONUP, 0, last.0, last.1);
    wait();
}

/// Shows the pointer there. The real one is elsewhere, which Windows notices with the next messages.
fn hover(window: &Window, x: i32, y: i32) {
    send(window, WM_MOUSEMOVE, 0, x, y);
    // SAFETY: the window belongs to this thread.
    let _ = unsafe { windows::Win32::Graphics::Gdi::UpdateWindow(window.hwnd()) };
}

fn click(window: &Window, x: i32, y: i32) {
    drag(window, &[(x, y)]);
}

/// Presses a button by its text, as a screen reader would find it.
fn press(window: &Window, name: &str) {
    let node = window.nodes().iter().find(|n| n.role != Role::Text && n.name.starts_with(name)).cloned();
    let node = node.unwrap_or_else(|| panic!("no {name}"));
    let c = node.rect.center();
    let scale = window.scale();
    click(window, (c.x * scale) as i32, (c.y * scale) as i32);
}

fn bitmap(window: &Window) -> Bitmap {
    let (pixels, w, h) = window.snapshot().expect("a picture of the window");
    // Transparent places lie on gray.
    let pixels = pixels.as_chunks::<4>().0.iter().map(|p| {
        let rest = (255 - u32::from(p[3])) * 128 / 255;
        let channel = |i: usize| (u32::from(p[i]) + rest).min(255);
        0xFF00_0000 | channel(2) << 16 | channel(1) << 8 | channel(0)
    });
    Bitmap::new(w as usize, h as usize, pixels.collect()).unwrap()
}

fn desktop(width: i32, height: i32) -> Bitmap {
    let options = WindowOptions {
        kind: Kind::Overlay,
        place: Place::Exact(RECT { left: AWAY.0, top: AWAY.1, right: AWAY.0 + width, bottom: AWAY.1 + height }),
        software: true,
        no_activate: true,
        ..Default::default()
    };
    let window = Window::open(options, Rc::new(RefCell::new(Desktop))).unwrap();
    pump(Duration::from_millis(50));
    let picture = bitmap(&window);
    window.close();
    picture
}

fn artificial(folder: &Path, at: (i32, i32), size: (i32, i32), scale: f64) -> Services {
    let bounds = PixelRect::new(at.0, at.1, size.0, size.1);
    let shot = ScreenCapture::new(desktop(size.0, size.1), bounds, &[MonitorArea { bounds, scale }]);
    let page = PixelRect::new(at.0 + size.0 / 10, at.1 + size.1 * 12 / 100, size.0 * 62 / 100, size.1 * 70 / 100);
    let mut services = Services::real();
    services.settings = Settings::at(UserSettings::File(folder.join("settings.json")));
    services.settings.save_ocr_language("en-US");
    services.take = Arc::new(move || Ok(shot.clone()));
    services.active_window = Arc::new(move || Some(page));
    services.windows = Arc::new(move || vec![screen::WindowArea { handle: 1, bounds: page }]);
    services.cursor = Arc::new(move || (at.0 + size.0 / 2, at.1 + size.1 / 2));
    services.copy_image = Arc::new(|_, picture| {
        println!("copied {}x{}", picture.width(), picture.height());
        Ok(())
    });
    services.copy_text = Arc::new(|_, text| {
        println!("copied {text:?}");
        Ok(())
    });
    services.scroll_host = Arc::new(|| Box::new(LongPage { at: 0, rows: 2600, begun: Instant::now() }));
    services.hide_from_capture = false;
    services.register_hotkeys = false;
    services.hidden_place = Some(AWAY);
    services
}

fn capture_ui(services: Services) -> Rc<CaptureUi> {
    let hooks = CaptureHooks {
        notify: Box::new(|text| println!("notification: {text}")),
        record: Box::new(|| println!("record")),
    };
    CaptureUi::with_services(hooks, services).unwrap()
}

struct PageWindow(ScreenshotPage);

impl View for PageWindow {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        let mut area = ui.bounds();
        area.cut_top(16.0);
        self.0.ui(ui, area.inset_xy(20.0, 0.0));
    }
    fn wake(&mut self) {
        self.0.wake();
    }
}

struct Pictures {
    folder: PathBuf,
    prefix: String,
    filter: String,
}

impl Pictures {
    fn wants(&self, group: &str) -> bool {
        self.filter.is_empty() || group.contains(&self.filter)
    }

    fn save(&self, window: &Window, name: &str) {
        let path = self.folder.join(format!("{}-{name}.png", self.prefix));
        output::write(&path, &bitmap(window)).unwrap();
    }
}

fn pictures(out: &Pictures, data: &Path) {
    let scale = f64::from(std::env::var("MINIMALAD_DPI").ok().and_then(|d| d.parse().ok()).unwrap_or(96.0_f32)) / 96.0;
    let services = artificial(data, AWAY, (1600, 1000), scale);
    let ui = capture_ui(services);
    let overlay = || ui.open_windows()[0].clone();
    let start = |kind| {
        ui.start(kind, Duration::ZERO, || {});
        wait();
    };
    if out.wants("overlay") {
        start(CaptureKind::Area);
        let w = overlay();
        out.save(&w, "overlay-1-hint");
        hover(&w, 700, 400);
        out.save(&w, "overlay-2-window");
        drag(&w, &[(300, 220), (600, 400), (1250, 640)]);
        out.save(&w, "overlay-3-selected");
        press(&w, minimalad_core::i18n::t("ShotShape"));
        drag(&w, &[(330, 250), (400, 260), (560, 330)]);
        press(&w, minimalad_core::i18n::t("ShotLine"));
        drag(&w, &[(600, 300), (700, 260), (820, 380)]);
        press(&w, minimalad_core::i18n::t("ShotMarker"));
        drag(&w, &[(340, 370), (400, 372), (640, 368)]);
        press(&w, minimalad_core::i18n::t("ShotPencil"));
        drag(&w, &[(860, 300), (880, 260), (900, 300), (920, 260), (940, 300), (960, 260)]);
        hover(&w, 700, 560);
        out.save(&w, "overlay-3b-brush");
        press(&w, minimalad_core::i18n::t("ShotMosaic"));
        press(&w, minimalad_core::i18n::t("ShotMosaicRect"));
        drag(&w, &[(340, 430), (500, 480)]);
        out.save(&w, "overlay-4-mosaic");
        press(&w, minimalad_core::i18n::t("ShotBlur"));
        drag(&w, &[(520, 430), (700, 480)]);
        press(&w, minimalad_core::i18n::t("ShotSolidEllipse"));
        drag(&w, &[(720, 430), (860, 500)]);
        press(&w, minimalad_core::i18n::t("ShotEraser"));
        drag(&w, &[(330, 372), (420, 372)]);
        press(&w, minimalad_core::i18n::t("ShotText"));
        click(&w, 340, 560);
        for unit in "Hello, 你好 é".encode_utf16() {
            // SAFETY: the window belongs to this thread.
            unsafe { SendMessageW(w.hwnd(), WM_CHAR, Some(WPARAM(unit.into())), None) };
        }
        wait();
        out.save(&w, "overlay-5-text");
        press(&w, minimalad_core::i18n::t("ShotPicker"));
        hover(&w, 1590, 990);
        out.save(&w, "overlay-6-picker-corner");
        click(&w, 1106, 362);
        hover(&w, 1107, 362);
        hover(&w, 1106, 362);
        out.save(&w, "overlay-7-picked");
        press(&w, minimalad_core::i18n::t("ShotPin"));
        wait();
        let pinned = overlay();
        out.save(&pinned, "pinned");
        pinned.close();
        start(CaptureKind::FullScreen);
        press(&overlay(), minimalad_core::i18n::t("ShotShape"));
        out.save(&overlay(), "overlay-8-full-screen");
        press(&overlay(), minimalad_core::i18n::t("ShotCloseHint"));
        wait();
    }
    if out.wants("text") {
        start(CaptureKind::Window);
        press(&overlay(), minimalad_core::i18n::t("ShotOcrHint"));
        out.save(&overlay(), "text-1-start");
        pump(Duration::from_millis(1500));
        out.save(&overlay(), "text-2-result");
        overlay().close();
        wait();
    }
    if out.wants("scroll") {
        start(CaptureKind::Scrolling);
        out.save(&overlay(), "scroll-1-choose");
        drag(&overlay(), &[(200, 200), (500, 400), (1000, 700)]);
        let begun = Instant::now();
        while ui.open_windows().len() < 6 && begun.elapsed() < Duration::from_secs(5) {
            wait();
        }
        pump(Duration::from_millis(700));
        out.save(&overlay(), "scroll-2-bar");
        let mut shown = false;
        while ui.is_active() && begun.elapsed() < Duration::from_secs(40) {
            wait();
            let windows = ui.open_windows();
            if windows.len() == 6 && windows[1].is_visible() {
                if !std::mem::replace(&mut shown, true) {
                    wait();
                    out.save(&windows[0], "scroll-3-end");
                    out.save(&windows[1], "scroll-4-handle");
                }
                press(&windows[0], minimalad_core::i18n::t("ShotScrollDone"));
            }
        }
        pump(Duration::from_millis(800));
        if let Some(result) = ui.open_windows().first() {
            out.save(result, "scroll-5-result");
            result.close();
        }
        wait();
    }
    if out.wants("settings") {
        ui.open_settings(None);
        pump(Duration::from_millis(300));
        let w = overlay();
        out.save(&w, "settings-1");
        // SAFETY: the window belongs to this thread.
        unsafe { SendMessageW(w.hwnd(), WM_ACTIVATE, Some(WPARAM(1)), None) };
        press(&w, minimalad_core::i18n::t("ShotHotkeyLabel"));
        out.save(&w, "settings-2-recording");
        send(&w, WM_KEYDOWN, VK_A.0.into(), 0, 0);
        wait();
        out.save(&w, "settings-3-refused");
        w.close();
        wait();
    }
    for (name, size) in
        [("page-1", (1000.0, 700.0)), ("page-2-small", (770.0, 560.0)), ("page-3-tall", (770.0, 1000.0))]
    {
        if out.wants("page") {
            let page = ui.page(ScreenshotPageHost { capture: Rc::new(|_| ()) }).unwrap();
            let options = WindowOptions {
                kind: Kind::App,
                size: Size { w: size.0, h: size.1 },
                place: Place::At(AWAY.0, AWAY.1),
                no_activate: true,
                ..Default::default()
            };
            let window = Window::open(options, Rc::new(RefCell::new(PageWindow(page)))).unwrap();
            pump(Duration::from_millis(300));
            out.save(&window, name);
            window.close();
            wait();
        }
    }
    ui.close_all();
    wait();
}

/// The same for a window without a screenshot: what the graphics driver keeps anyway.
fn measure_plain(cycles: usize) {
    let area = screen::virtual_screen();
    memory("before");
    for _ in 0..cycles {
        let options = WindowOptions {
            kind: Kind::Overlay,
            place: Place::Exact(RECT { left: area.x, top: area.y, right: area.right(), bottom: area.bottom() }),
            no_activate: true,
            topmost: true,
            ..Default::default()
        };
        let begun = Instant::now();
        let window = Window::open(options, Rc::new(RefCell::new(Desktop))).unwrap();
        while window.frame_count() == 0 {
            pump(Duration::ZERO);
        }
        println!("visible after {:.0} ms", begun.elapsed().as_secs_f64() * 1e3);
        pump(Duration::from_millis(300));
        memory("  open");
        window.close();
        pump(Duration::from_millis(500));
        memory("closed");
    }
}

fn memory(name: &str) {
    let private = minimalad_win32::process::own_memory().private_bytes;
    println!("{name}: {:.1} MB private", private as f64 / 1e6);
}

fn measure(data: &Path, cycles: usize) {
    let mut services = Services::real();
    services.settings = Settings::at(UserSettings::File(data.join("settings.json")));
    services.register_hotkeys = false;
    let take = services.take.clone();
    let took = Arc::new(std::sync::Mutex::new(Duration::ZERO));
    let spent = took.clone();
    // The time of the real picture counts, but the overlay shows an empty one.
    services.take = Arc::new(move || {
        let begun = Instant::now();
        let shot = take()?;
        *spent.lock().unwrap() = begun.elapsed();
        let (w, h) = (shot.image.width(), shot.image.height());
        let monitors = screen::monitors();
        Ok(ScreenCapture::new(Bitmap::new(w, h, vec![0xFF60_7080; w * h])?, shot.bounds, &monitors))
    });
    services.copy_image = Arc::new(|_, _| Ok(()));
    // Does not take the keyboard from the user.
    services.hidden_place = Some(AWAY);
    services.windows = Arc::new(Vec::new);
    let ui = capture_ui(services);
    memory("before");
    for _ in 0..cycles {
        let done = Rc::new(Cell::new(false));
        let is_done = done.clone();
        let begun = Instant::now();
        ui.start(CaptureKind::Area, Duration::ZERO, move || is_done.set(true));
        let window = ui.open_windows()[0].clone();
        while window.frame_count() == 0 {
            pump(Duration::ZERO);
        }
        // SAFETY: waits for the next picture of the desktop.
        let _ = unsafe { DwmFlush() };
        let visible = begun.elapsed();
        let picture = *took.lock().unwrap();
        let hardware = window.is_hardware_drawn();
        let size = window.bounds();
        send(&window, WM_LBUTTONDOWN, 1, 300, 200);
        let (frames, begun) = (window.frame_count(), Instant::now());
        let mut i = 0;
        while begun.elapsed() < Duration::from_millis(700) {
            i += 1;
            send(&window, WM_MOUSEMOVE, 1, 400 + i % 2500, 300 + i % 1000);
            pump(Duration::ZERO);
        }
        let rate = (window.frame_count() - frames) as f64 / begun.elapsed().as_secs_f64();
        send(&window, WM_LBUTTONUP, 0, 2400, 1200);
        memory("  open");
        println!(
            "visible after {:.0} ms (picture {:.0} ms), {}x{}, GPU {hardware}, {rate:.0} frames/s while dragging",
            visible.as_secs_f64() * 1e3,
            picture.as_secs_f64() * 1e3,
            size.right - size.left,
            size.bottom - size.top,
        );
        send(&window, WM_KEYDOWN, VK_RETURN.0.into(), 0, 0);
        let begun = Instant::now();
        while !done.get() && begun.elapsed() < Duration::from_secs(5) {
            pump(Duration::from_millis(5));
        }
        drop(window);
        pump(Duration::from_millis(500));
        memory("closed");
    }
    ui.close_all();
}

fn main() {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let argument = |i: usize| arguments.get(i).map_or("", String::as_str);
    initialize();
    let data = std::env::temp_dir().join(format!("minimalad-capture-example-{}", std::process::id()));
    std::fs::create_dir_all(&data).unwrap();
    let look = |theme: &str, language: &str| {
        let theme = [Theme::Light, Theme::Sunny, Theme::Dark].into_iter().find(|t| format!("{t:?}") == theme);
        theme::set_theme(theme.unwrap_or(Theme::Light));
        let language = [Language::English, Language::French, Language::Chinese]
            .into_iter()
            .find(|l| l.code().starts_with(language));
        set_language(language.unwrap_or(Language::English));
    };
    match argument(0) {
        "pictures" => {
            look(argument(2), argument(3));
            let folder = PathBuf::from(argument(1));
            std::fs::create_dir_all(&folder).unwrap();
            let prefix = format!("{}-{}", argument(2), argument(3));
            pictures(&Pictures { folder, prefix, filter: argument(4).to_string() }, &data);
        }
        "show" => {
            look(argument(1), argument(2));
            let mut services = artificial(&data, (200, 100), (1600, 1000), 1.0);
            // Does not take the keyboard from the user.
            services.hidden_place = Some(AWAY);
            let ui = capture_ui(services);
            ui.start(CaptureKind::Window, Duration::ZERO, || {});
            println!("{}", std::process::id());
            pump(Duration::from_secs(10));
            ui.close_all();
        }
        "plain" => measure_plain(argument(1).parse().unwrap_or(4)),
        "time" => measure(&data, argument(1).parse().unwrap_or(5)),
        _ => println!("pictures <folder> [theme] [language] | show | time [cycles]"),
    }
    pump(Duration::from_millis(50));
    let _ = std::fs::remove_dir_all(&data);
}
