//! Stand-ins for this PC, and a window off the screen. Nothing here cleans, switches or deletes anything real.
#![allow(dead_code)]

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use minimalad_cleanup::{Action, CleanupCategory, CleanupResult, CleanupStatus};
use minimalad_startup::*;
use minimalad_toolkit::window::{self, Kind, Page, Place, initialize};
use minimalad_toolkit::*;
use minimalad_view_tools::{CleanupPage, DiskUsagePage, RunCleanup, StartupPage, StartupSystem, ToolsHost};
use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::VIRTUAL_KEY;
use windows::Win32::UI::WindowsAndMessaging::*;

type Call = (Action, bool, Vec<CleanupCategory>);

/// Remembers what it was asked to do.
#[derive(Default)]
pub struct FakeCleanup {
    pub calls: Mutex<Vec<Call>>,
    pub decline: AtomicBool,
    pub pause: Duration,
}

impl FakeCleanup {
    pub fn run(self: &Arc<Self>) -> RunCleanup {
        let fake = self.clone();
        Arc::new(move |action, elevate, categories, report, cancel| {
            fake.calls.lock().unwrap().push((action, elevate, categories.to_vec()));
            let was_cleaned = |c: CleanupCategory| {
                let calls = fake.calls.lock().unwrap();
                action == Action::Scan
                    && calls.iter().any(|(a, _, all)| *a == Action::Clean && all.contains(&c))
                    && !fake.decline.load(Ordering::Relaxed)
            };
            let mut results = Vec::new();
            for (index, category) in categories.iter().copied().enumerate() {
                std::thread::sleep(fake.pause);
                let mut result = CleanupResult::new(category, CleanupStatus::Done);
                if cancel.load(Ordering::Relaxed) {
                    result.status = CleanupStatus::Cancelled;
                } else if elevate && action == Action::Clean && fake.decline.load(Ordering::Relaxed) {
                    result.status = CleanupStatus::Declined;
                } else if category.needs_admin() && !elevate {
                    result.status = CleanupStatus::NeedsAdmin;
                } else if was_cleaned(category) {
                    result.in_use = 12;
                } else {
                    result.files = 15_354 / (index as u64 * 7 + 1);
                    result.bytes = 11_407_683_000 / (index as u64 * 9 + 1);
                    result.recent = 214 * u64::from(index == 0);
                    result.in_use = 12;
                }
                report(&result);
                results.push(result);
            }
            results
        })
    }
}

pub struct FakeStartup {
    pub report: Mutex<StartupReport>,
    pub switched: Mutex<Vec<(String, bool)>>,
    pub answer: StartupSwitchResult,
    pub reads: AtomicU32,
}

fn item(name: &str, source: StartupSource, command: &str, publisher: Option<&str>, notes: StartupNotes) -> StartupItem {
    let kind = if source.is_task() { StartupSwitchKind::Task } else { StartupSwitchKind::UserRun };
    let is_signed = !notes.has(StartupNotes::NOT_SIGNED) && !notes.has(StartupNotes::FILE_MISSING);
    StartupItem {
        name: name.into(),
        source,
        location: if source.is_task() {
            format!(r"\{name}")
        } else {
            r"HKCU\SOFTWARE\Microsoft\Windows\CurrentVersion\Run".into()
        },
        command: command.into(),
        file_path: Some(command.trim_matches('"').split("\" ").next().unwrap_or_default().into()),
        state: StartupState::Enabled,
        signature: if is_signed { SignatureState::Valid } else { SignatureState::NotSigned },
        publisher: publisher.map(Into::into),
        notes,
        switch: Some(StartupSwitch { kind, name: name.into() }),
    }
}

impl Default for FakeStartup {
    fn default() -> Self {
        use StartupSource::*;
        let none = StartupNotes::NONE;
        let odd = StartupNotes::NOT_SIGNED | StartupNotes::TEMP_FOLDER;
        let mut items = vec![
            item(
                "Example Drive",
                RunCurrentUser,
                r#""C:\Program Files\Example\Drive.exe" /background"#,
                Some("Example Corporation"),
                none,
            ),
            item(
                "Audio Control Panel",
                RunAllUsers,
                r"C:\Windows\System32\notepad.exe",
                Some("Sample Audio Ltd."),
                none,
            ),
            item("updater", RunCurrentUser, r"C:\Users\Public\Temp\updater.exe", None, odd),
            item(
                "Example Updater",
                TaskAtLogon,
                r#""C:\Program Files\Example\Update.exe" /silent"#,
                Some("Example Corporation"),
                none,
            ),
            item("Backup helper", FolderAllUsers, r"C:\Tools\backup.exe", None, StartupNotes::FILE_MISSING),
            item(
                "Old messenger",
                RunCurrentUser,
                r"C:\Program Files\Messenger\messenger.exe",
                Some("Messenger GmbH"),
                none,
            ),
        ];
        items[5].state = StartupState::Disabled;
        for i in 0..14 {
            let command = format!(r"C:\Program Files\Sample {i}\sample.exe");
            items.push(item(&format!("Sample program {i}"), RunAllUsers, &command, Some("Sample Software"), none));
        }
        let error =
            StartupReadError { location: r"HKLM\SOFTWARE\Example".into(), access_denied: true, message: String::new() };
        Self {
            report: Mutex::new(StartupReport { items, errors: vec![error], tasks_may_be_hidden: true }),
            switched: Mutex::default(),
            answer: StartupSwitchResult::Done,
            reads: AtomicU32::new(0),
        }
    }
}

impl StartupSystem for FakeStartup {
    fn read(&self) -> StartupReport {
        self.reads.fetch_add(1, Ordering::Relaxed);
        self.report.lock().unwrap().clone()
    }
    fn set_enabled(&self, switch: &StartupSwitch, enabled: bool) -> StartupSwitchResult {
        self.switched.lock().unwrap().push((switch.name.clone(), enabled));
        self.answer
    }
}

/// A folder with files of its own, removed at the end.
pub struct Folder(pub PathBuf);

impl Folder {
    pub fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let name = format!("minimalad-view-tools-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
        let root = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&root).unwrap();
        // The scan reports the long name.
        Self(minimalad_disk::resolve(&root))
    }

    pub fn file(&self, name: impl AsRef<Path>, size: u64) -> PathBuf {
        let path = self.0.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, vec![7; size as usize]).unwrap();
        path
    }

    /// Looks like a real folder, in a few megabytes.
    pub fn sample() -> Self {
        let folder = Self::new();
        for (name, size) in [
            (r"Videos\Holiday in the mountains 2024.mp4", 5_200_000),
            (r"Videos\Birthday.mp4", 2_100_000),
            (r"Videos\Raw\clip-0001.mov", 1_400_000),
            (r"Projects\engine\target\engine.pdb", 2_600_000),
            (r"Projects\engine\target\engine.dll", 1_300_000),
            (r"Projects\engine\source\main.rs", 40_000),
            (r"Archives\backup-2025-12.zip", 3_300_000),
            (r"Archives\photos.7z", 900_000),
            (r"Documents\Report with a very long name that does not fit into one line of the list.pdf", 700_000),
            (r"Documents\notes.txt", 9_000),
            ("readme", 4_000),
        ] {
            folder.file(name, size);
        }
        for i in 0..60 {
            folder.file(format!(r"Pictures\IMG_{i:04}.jpg"), 20_000 + i * 2_000);
        }
        let _ = std::fs::hard_link(folder.0.join(r"Videos\Birthday.mp4"), folder.0.join(r"Archives\Birthday copy.mp4"));
        folder
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[derive(Default)]
pub struct Log {
    pub status: RefCell<Vec<String>>,
    pub scanned: RefCell<Vec<PathBuf>>,
    pub found_malware: Cell<bool>,
}

pub fn host(log: &Rc<Log>) -> ToolsHost {
    let (a, b) = (log.clone(), log.clone());
    ToolsHost {
        status: Rc::new(move |text| a.status.borrow_mut().push(text)),
        scan_file: Rc::new(move |path, malware| {
            b.scanned.borrow_mut().push(path);
            if b.found_malware.get() {
                malware();
            }
        }),
    }
}

/// One of the pages, with what it was given.
pub enum Tool {
    Disk(DiskUsagePage),
    Cleanup(CleanupPage),
    Startup(StartupPage),
}

impl Tool {
    pub fn page(&mut self) -> &mut dyn Page {
        match self {
            Tool::Disk(p) => p,
            Tool::Cleanup(p) => p,
            Tool::Startup(p) => p,
        }
    }
}

pub struct Main {
    pub tool: Tool,
    pub log: Rc<Log>,
}

impl View for Main {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        let area = ui.bounds();
        let background = ui.colors.background;
        ui.scene.fill(area, background);
        self.tool.page().ui(ui, area.inset(16.0));
    }
    fn destroyed(&mut self) {
        window::quit(0);
    }
}

pub struct Driver {
    pub window: Window,
    pub main: Rc<RefCell<Main>>,
}

impl Driver {
    pub fn new(size: Size, make: impl FnOnce(ToolsHost) -> Tool) -> Self {
        initialize();
        let log = Rc::new(Log::default());
        let mut tool = make(host(&log));
        tool.page().visible(true);
        let main = Rc::new(RefCell::new(Main { tool, log }));
        let options = WindowOptions {
            kind: Kind::Popup,
            size: Size { w: size.w + 32.0, h: size.h + 32.0 },
            place: Place::At(-30000, -30000),
            software: true,
            no_activate: true,
            ..Default::default()
        };
        let window = Window::open(options, main.clone()).unwrap();
        Self { window, main }
    }

    fn send(&self, message: u32, wparam: usize, lparam: isize) {
        // SAFETY: the window belongs to this thread.
        unsafe { SendMessageW(self.window.hwnd(), message, Some(WPARAM(wparam)), Some(LPARAM(lparam))) };
        self.pump();
    }

    pub fn pump(&self) {
        let mut message = MSG::default();
        // SAFETY: handles the queue of this thread.
        unsafe {
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&message);
            }
            let _ = windows::Win32::Graphics::Gdi::UpdateWindow(self.window.hwnd());
        }
    }

    pub fn wait(&self, time: Duration) {
        let end = Instant::now() + time;
        while Instant::now() < end {
            self.pump();
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    pub fn wait_for(&self, what: &str, ready: impl Fn() -> bool) {
        let end = Instant::now() + Duration::from_secs(20);
        while !ready() {
            assert!(Instant::now() < end, "no {what}; status: {:?}", self.status());
            self.wait(Duration::from_millis(10));
        }
    }

    pub fn status(&self) -> Vec<String> {
        self.main.borrow().log.status.borrow().clone()
    }

    fn mouse(&self, x: f32, y: f32, down: u32, up: u32) {
        let scale = self.window.scale();
        let at = ((x * scale) as isize) | (((y * scale) as isize) << 16);
        self.send(WM_MOUSEMOVE, 0, at);
        self.send(down, 1, at);
        self.send(up, 0, at);
    }

    pub fn click(&self, x: f32, y: f32) {
        self.mouse(x, y, WM_LBUTTONDOWN, WM_LBUTTONUP);
    }

    pub fn double_click(&self, x: f32, y: f32) {
        self.click(x, y);
        self.mouse(x, y, WM_LBUTTONDBLCLK, WM_LBUTTONUP);
    }

    pub fn right_click(&self, x: f32, y: f32) {
        self.mouse(x, y, WM_RBUTTONDOWN, WM_RBUTTONUP);
    }

    pub fn hover(&self, x: f32, y: f32) {
        let scale = self.window.scale();
        self.send(WM_MOUSEMOVE, 0, ((x * scale) as isize) | (((y * scale) as isize) << 16));
    }

    pub fn key(&self, key: VIRTUAL_KEY) {
        self.send(WM_KEYDOWN, key.0.into(), 0);
    }

    pub fn write(&self, text: &str) {
        for unit in text.encode_utf16() {
            self.send(WM_CHAR, unit.into(), 0);
        }
    }
}
