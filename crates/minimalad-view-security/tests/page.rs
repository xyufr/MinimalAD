//! The page in a real window off the screen, used with the keyboard. One test, because all share one data folder.

mod support;

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, Instant};

use minimalad_core::config::EngineBackendMode;
use minimalad_toolkit::window::{Kind, Place, initialize};
use minimalad_toolkit::*;
use minimalad_view_security::{Host, Section};
use support::{Shell, sample};
use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

struct Driver {
    window: Window,
    shell: Rc<RefCell<Shell>>,
}

impl Driver {
    fn new() -> Self {
        support::folder();
        initialize();
        let shell = Rc::new(RefCell::new(Shell::new()));
        let options = WindowOptions {
            kind: Kind::Popup,
            size: Size { w: 900.0, h: 700.0 },
            place: Place::At(-30000, -30000),
            software: true,
            no_activate: true,
            ..Default::default()
        };
        let window = Window::open(options, shell.clone()).unwrap();
        let driver = Self { window, shell };
        driver.pump();
        driver
    }

    fn pump(&self) {
        self.window.refresh();
        let mut message = MSG::default();
        // SAFETY: handles the queue of this thread.
        unsafe {
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&message);
            }
            let _ = windows::Win32::Graphics::Gdi::UpdateWindow(self.window.hwnd());
        }
    }

    fn key(&self, key: VIRTUAL_KEY) {
        // SAFETY: the window belongs to this thread.
        unsafe { SendMessageW(self.window.hwnd(), WM_KEYDOWN, Some(WPARAM(key.0.into())), Some(LPARAM(0))) };
        self.pump();
    }

    fn focus(&self, id: &'static str) {
        self.shell.borrow().focus.set(Some(id));
        self.pump();
    }

    fn press(&self, id: &'static str) {
        self.focus(id);
        self.key(VK_RETURN);
    }

    fn show(&self, section: Section) {
        self.shell.borrow_mut().page.show(section);
        self.pump();
    }

    fn wait(&self, what: &str, done: impl Fn(&Shell) -> bool) {
        let started = Instant::now();
        while !done(&self.shell.borrow()) {
            assert!(started.elapsed() < Duration::from_secs(20), "{what}; {}", self.status());
            std::thread::sleep(Duration::from_millis(10));
            self.pump();
        }
        self.pump();
    }

    fn status(&self) -> String {
        self.shell.borrow().app.status.borrow().clone()
    }

    fn quarantined(&self) -> usize {
        self.shell.borrow().app.client().list_quarantine().len()
    }

    /// Selects the first row of a list, once it is there, and answers a question about it.
    fn ask_about_first(&self, button: &'static str) {
        // The list is read on another thread and there is no sign of its end outside the page.
        for _ in 0..50 {
            std::thread::sleep(Duration::from_millis(10));
            self.pump();
        }
        self.focus("quarantine");
        self.key(VK_DOWN);
        self.press(button);
    }
}

#[test]
fn everything_can_be_done_with_the_keyboard() {
    let d = Driver::new();
    let folder = sample(2);
    d.shell.borrow().antivirus.scan(&folder);
    assert_eq!(d.shell.borrow().app.shown.get(), 1);
    assert!(d.shell.borrow().page.is_busy());
    d.wait("the scan", |shell| !shell.antivirus.is_scanning());
    assert!(d.status().contains("Threats 2"), "{}", d.status());
    assert_eq!(d.quarantined(), 2);
    let files = || std::fs::read_dir(&folder).unwrap().count();
    assert_eq!(files(), 14);

    d.show(Section::Quarantine);
    d.ask_about_first("quarantine-restore");
    assert_eq!(d.quarantined(), 2, "nothing happens before the answer");
    d.key(VK_RETURN);
    d.wait("the restored file", |_| files() == 15);
    d.wait("the status", |shell| shell.app.status.borrow().starts_with("Restored file to:"));
    assert_eq!(d.quarantined(), 1);

    d.ask_about_first("quarantine-delete");
    d.key(VK_RETURN);
    assert_eq!(d.quarantined(), 1, "Enter does not delete");
    d.ask_about_first("quarantine-delete");
    d.key(VK_TAB);
    d.key(VK_RETURN);
    d.wait("the deletion", |shell| shell.app.status.borrow().contains("deleted"));
    assert_eq!((d.quarantined(), files()), (0, 15));

    d.show(Section::DevTools);
    let trusted = || d.shell.borrow().app.config.borrow().trusted_dev_directories.len();
    d.focus("trusted-folders");
    d.key(VK_DOWN);
    d.press("trusted-remove");
    assert_eq!(trusted(), 2, "changes count after saving");
    d.press("dev-save");
    assert_eq!(trusted(), 1);
    assert_eq!(d.shell.borrow().app.client().config().trusted_dev_directories.len(), 1);
    d.focus("trusted-folders");
    d.key(VK_DOWN);
    d.key(VK_DELETE);
    d.press("dev-sync");
    d.pump();
    assert_eq!((trusted(), d.shell.borrow().app.synced.get()), (0, 1), "saved first, then synced once");

    d.show(Section::Engine);
    d.focus("engine-mode");
    d.key(VK_DOWN);
    d.press("engine-save");
    assert_eq!(d.shell.borrow().app.config.borrow().engine_mode, EngineBackendMode::ClamAvExternal);
    d.shell.borrow().app.config.borrow_mut().engine_mode = EngineBackendMode::Auto;
    d.pump();
    d.press("engine-save");
    let mode = d.shell.borrow().app.config.borrow().engine_mode;
    assert_eq!(mode, EngineBackendMode::Auto, "a change from outside is taken over");

    d.shell.borrow().antivirus.scan(Path::new(r"C:\Windows\System32"));
    d.pump();
    d.press("scan-cancel");
    let started = Instant::now();
    d.wait("the end of the canceled scan", |shell| !shell.antivirus.is_scanning());
    assert!(started.elapsed() < Duration::from_secs(5));
    assert!(d.status().starts_with("Scan canceled"), "{}", d.status());
    let _ = std::fs::remove_dir_all(support::folder());
}
