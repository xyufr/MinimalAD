//! The windows off the screen, driven by the messages Windows would send. The back ends are fakes.

mod fakes;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use fakes::{FakeSetup, FakeUpdates, failed};
use minimalad_installer::{Mode, Outcome, Removed, SetupError};
use minimalad_toolkit::window::{Kind, Place, initialize};
use minimalad_toolkit::*;
use minimalad_update::{UpdateError, Version};
use minimalad_view_setup::setup::{self, Choice, SetupView};
use minimalad_view_setup::uninstall::{self, UninstallView};
use minimalad_view_setup::{UpdateHost, Updates, outcome};
use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

fn hidden(options: WindowOptions) -> WindowOptions {
    WindowOptions {
        kind: Kind::Popup,
        place: Place::At(-30000, -30000),
        software: true,
        no_activate: true,
        backdrop: false,
        ..options
    }
}

fn pump() {
    let mut message = MSG::default();
    // SAFETY: handles the queue of this thread.
    unsafe {
        while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
            DispatchMessageW(&message);
        }
    }
}

fn wait(what: &str, done: impl Fn() -> bool) {
    let begun = Instant::now();
    while !done() {
        assert!(begun.elapsed() < Duration::from_secs(10), "{what}");
        std::thread::sleep(Duration::from_millis(5));
        pump();
    }
    pump();
}

fn send(window: &Window, message: u32, wparam: usize) {
    // No refresh before it: a window that forgets to draw its new state has to fail here.
    pump();
    // SAFETY: the window belongs to this thread.
    unsafe { SendMessageW(window.hwnd(), message, Some(WPARAM(wparam)), Some(LPARAM(0))) };
    pump();
}

fn keys(window: &Window, keys: &[VIRTUAL_KEY]) {
    for key in keys {
        send(window, WM_KEYDOWN, key.0.into());
    }
}

struct Setup {
    window: Window,
    view: Rc<RefCell<SetupView>>,
    backend: Arc<FakeSetup>,
    choice: Rc<RefCell<Vec<Choice>>>,
}

impl Setup {
    fn new(backend: FakeSetup) -> Self {
        initialize();
        let backend = Arc::new(backend);
        let choice = Rc::new(RefCell::new(Vec::new()));
        let chosen = choice.clone();
        let (window, view) =
            setup::open_with(hidden(setup::window_options()), backend.clone(), move |c| chosen.borrow_mut().push(c))
                .unwrap();
        let setup = Self { window, view, backend, choice };
        setup.ready();
        setup
    }

    fn ready(&self) {
        wait("the folder is checked", || self.view.borrow().is_ready());
    }

    fn installs(&self) -> usize {
        self.backend.installed.lock().unwrap().len()
    }

    /// The page after the progress page. Enter on its main button tells which one it is.
    fn settle(&self) {
        std::thread::sleep(Duration::from_millis(60));
        pump();
        self.window.refresh();
        pump();
    }
}

#[test]
fn installs_with_the_keyboard() {
    let s = Setup::new(FakeSetup::default());
    keys(&s.window, &[VK_RETURN]);
    wait("it installs", || s.installs() == 1);
    s.settle();
    let options = s.backend.installed.lock().unwrap()[0].clone();
    assert!(options.install_service && options.start_with_windows);
    assert_eq!(options.install_dir, fakes::folder(r"C:\Program Files\MinimalAD"));
    keys(&s.window, &[VK_RETURN]);
    let start = Choice::Start(fakes::folder(r"C:\Program Files\MinimalAD\MinimalAD.exe"));
    assert_eq!(*s.choice.borrow(), [start]);
    assert!(!s.window.is_open());
}

#[test]
fn refuses_a_bad_folder_and_reacts_to_typing() {
    let s = Setup::new(FakeSetup::default());
    s.view.borrow_mut().picked(&fakes::folder(r"C:\Users\Public"));
    assert_eq!(s.view.borrow().path(), r"C:\Users\Public\MinimalAD", "a folder of its own is added");
    assert!(!s.view.borrow().is_ready());
    s.window.refresh();
    s.settle();
    s.settle();
    assert!(!s.view.borrow().is_ready());
    keys(&s.window, &[VK_RETURN]);
    assert_eq!(s.installs(), 0);

    s.view.borrow_mut().picked(&fakes::folder(r"C:\Tools\MinimalAD"));
    s.window.refresh();
    s.ready();
    keys(&s.window, &[VK_TAB, VK_TAB, VK_END]);
    for unit in "X".encode_utf16() {
        send(&s.window, WM_CHAR, unit.into());
    }
    assert!(s.view.borrow().path().contains('X'), "{}", s.view.borrow().path());
    assert!(!s.view.borrow().is_ready(), "checked again first");
    s.window.refresh();
    s.ready();
    keys(&s.window, &[VK_RETURN]);
    wait("Enter in the text box installs", || s.installs() == 1);
}

#[test]
fn a_build_without_the_service_installs_without_it() {
    let s = Setup::new(FakeSetup { has_service: false, ..Default::default() });
    // Run without installing, path, browse, start with Windows: the service switch is skipped.
    keys(&s.window, &[VK_TAB, VK_TAB, VK_TAB, VK_TAB, VK_SPACE]);
    s.ready();
    keys(&s.window, &[VK_TAB, VK_RETURN]);
    wait("it installs", || s.installs() == 1 || !s.choice.borrow().is_empty());
    let installed = s.backend.installed.lock().unwrap().clone();
    assert_eq!(installed.len(), 1, "{:?}", s.choice.borrow());
    assert!(!installed[0].install_service && !installed[0].start_with_windows);
}

#[test]
fn an_error_can_be_retried() {
    let s = Setup::new(FakeSetup { error: Mutex::new(Some(failed(&["x"]))), ..Default::default() });
    keys(&s.window, &[VK_RETURN]);
    wait("it installs", || s.installs() == 1);
    s.settle();
    keys(&s.window, &[VK_RETURN]);
    wait("it tries again", || s.installs() == 2);
    s.settle();
    keys(&s.window, &[VK_ESCAPE]);
    assert_eq!(*s.choice.borrow(), [Choice::Quit]);
}

#[test]
fn declining_leads_back_to_the_options() {
    let s = Setup::new(FakeSetup { error: Mutex::new(Some(SetupError::Declined)), ..Default::default() });
    keys(&s.window, &[VK_RETURN]);
    wait("it installs", || s.installs() == 1);
    s.settle();
    s.ready();
    s.window.close();
    pump();
    assert_eq!(*s.choice.borrow(), [Choice::Quit]);
}

#[test]
fn stays_open_while_it_works() {
    let s = Setup::new(FakeSetup { pause: Duration::from_millis(60), ..Default::default() });
    keys(&s.window, &[VK_RETURN]);
    wait("it installs", || s.installs() == 1);
    send(&s.window, WM_CLOSE, 0);
    keys(&s.window, &[VK_ESCAPE]);
    assert!(s.window.is_open() && s.choice.borrow().is_empty());
    std::thread::sleep(Duration::from_millis(700));
    s.settle();
    send(&s.window, WM_CLOSE, 0);
    assert!(!s.window.is_open());
    assert_eq!(*s.choice.borrow(), [Choice::Quit]);
}

struct Uninstall {
    window: Window,
    view: Rc<RefCell<UninstallView>>,
    backend: Arc<FakeSetup>,
    closed: Rc<Cell<u32>>,
}

impl Uninstall {
    fn new(backend: FakeSetup) -> Self {
        initialize();
        let (backend, closed) = (Arc::new(backend), Rc::new(Cell::new(0)));
        let count = closed.clone();
        let done = move || count.set(count.get() + 1);
        let (window, view) = uninstall::open_with(hidden(uninstall::window_options()), backend.clone(), done).unwrap();
        window.refresh();
        pump();
        Self { window, view, backend, closed }
    }

    fn purged(&self) -> Vec<bool> {
        self.backend.purged.lock().unwrap().clone()
    }
}

#[test]
fn uninstalling_starts_with_cancel_and_keeps_data() {
    let u = Uninstall::new(FakeSetup::default());
    keys(&u.window, &[VK_RETURN]);
    assert_eq!((u.purged(), u.closed.get()), (vec![], 1), "Enter cancels");

    let u = Uninstall::new(FakeSetup::default());
    u.window.refresh();
    // Buttons are placed from the right, so the main one comes first.
    keys(&u.window, &[VK_TAB, VK_TAB, VK_TAB, VK_RETURN]);
    wait("it uninstalls", || !u.purged().is_empty());
    assert_eq!(u.purged(), [false]);
}

#[test]
fn deleting_the_data_is_asked_about_twice() {
    let u = Uninstall::new(FakeSetup::default());
    keys(&u.window, &[VK_TAB, VK_TAB, VK_SPACE]);
    assert!(u.view.borrow().deletes_data());
    keys(&u.window, &[VK_TAB, VK_RETURN]);
    assert!(u.purged().is_empty(), "the question comes first");
    keys(&u.window, &[VK_RETURN]);
    assert!(u.purged().is_empty(), "Enter does not delete");
    keys(&u.window, &[VK_TAB]);
    u.window.refresh();
    keys(&u.window, &[VK_ESCAPE]);
    assert_eq!((u.purged(), u.closed.get()), (vec![], 1));
}

#[test]
fn confirmed_deletion_reaches_the_uninstaller() {
    let u = Uninstall::new(FakeSetup::default());
    keys(&u.window, &[VK_TAB, VK_TAB, VK_SPACE, VK_TAB, VK_RETURN]);
    pump();
    keys(&u.window, &[VK_TAB, VK_RETURN]);
    wait("it uninstalls", || !u.purged().is_empty());
    assert_eq!(u.purged(), [true]);
}

#[test]
fn shows_results_of_the_helper() {
    initialize();
    let line = |text: &[&str]| {
        minimalad_installer::CommandLine::parse(&text.iter().map(|t| (*t).to_owned()).collect::<Vec<_>>())
    };
    let update = |result| Outcome { mode: Mode::Update, result, removed: Removed::default() };
    assert!(!outcome::is_needed(&line(&["--update"]), &update(Ok(()))));
    assert!(outcome::is_needed(&line(&["--update"]), &update(Err(SetupError::NotElevated))));
    assert!(!outcome::is_needed(&line(&["--uninstall", "--helper"]), &update(Err(SetupError::NotElevated))));

    let closed = Rc::new(Cell::new(false));
    let done = closed.clone();
    let removed = Removed { left: vec!["service".into()], at_restart: true };
    let result = Outcome { mode: Mode::Uninstall, result: Ok(()), removed };
    let window = outcome::open_with(hidden(outcome::window_options()), result, move || done.set(true)).unwrap();
    keys(&window, &[VK_RETURN]);
    assert!(closed.get() && !window.is_open());
}

// --- Update ---------------------------------------------------------------------------------------------------

struct Main(Updates);

impl View for Main {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        let mut bar = rect(0.0, 0.0, ui.size.w, 48.0);
        self.0.title_button(ui, &mut bar, false);
        assert!(bar.w < ui.size.w - 40.0);
        self.0.dialog(ui);
    }
}

struct Update {
    updates: Updates,
    window: Window,
    log: Rc<RefCell<Vec<String>>>,
    busy: Rc<Cell<bool>>,
    backend: Arc<FakeUpdates>,
}

impl Update {
    fn new(backend: FakeUpdates) -> Self {
        initialize();
        let backend = Arc::new(backend);
        let (log, busy) = (Rc::new(RefCell::new(Vec::new())), Rc::new(Cell::new(false)));
        let (l1, l2, l3, b) = (log.clone(), log.clone(), log.clone(), busy.clone());
        let host = UpdateHost {
            new_version: Rc::new(move |v: Version| l1.borrow_mut().push(format!("new {v}"))),
            is_busy: Rc::new(move || b.get()),
            exit: Rc::new(move || l2.borrow_mut().push("exit".into())),
            restart: Rc::new(move || l3.borrow_mut().push("restart".into())),
        };
        let updates = Updates::with(backend.clone(), host);
        let options = hidden(WindowOptions { size: Size { w: 830.0, h: 640.0 }, ..Default::default() });
        let window = Window::open(options, Rc::new(RefCell::new(Main(updates.clone())))).unwrap();
        window.refresh();
        pump();
        Self { updates, window, log, busy, backend }
    }

    fn enter(&self) {
        keys(&self.window, &[VK_RETURN]);
        // In small steps, so that every page is drawn and not only the last one.
        for _ in 0..100 {
            std::thread::sleep(Duration::from_millis(2));
            pump();
        }
    }

    fn applied(&self) -> u32 {
        self.backend.applied.load(Ordering::SeqCst)
    }
}

#[test]
fn updates_an_installation_with_the_keyboard() {
    let u = Update::new(FakeUpdates { pause: Duration::from_millis(1), ..Default::default() });
    keys(&u.window, &[VK_TAB]);
    u.enter(); // Check.
    u.enter(); // Download.
    assert_eq!((u.backend.downloads.load(Ordering::SeqCst), u.applied()), (1, 0));

    u.busy.set(true);
    u.enter();
    assert_eq!(u.applied(), 0, "a recording is not cut off");
    u.busy.set(false);
    u.enter();
    wait("the installer starts", || !u.log.borrow().is_empty());
    assert_eq!((u.applied(), u.log.borrow().clone()), (1, vec!["exit".to_owned()]));
}

#[test]
fn a_portable_copy_asks_for_a_restart() {
    let u = Update::new(FakeUpdates { installed: false, ..Default::default() });
    u.updates.check();
    std::thread::sleep(Duration::from_millis(80));
    pump();
    for _ in 0..3 {
        u.enter(); // Download, replace, restart.
    }
    wait("it restarts", || !u.log.borrow().is_empty());
    assert_eq!((u.applied(), u.log.borrow().clone()), (1, vec!["restart".to_owned()]));
}

#[test]
fn a_download_can_go_on_or_be_cancelled() {
    let u = Update::new(FakeUpdates { stop_at: Some(40), ..Default::default() });
    u.updates.check();
    std::thread::sleep(Duration::from_millis(80));
    pump();
    u.enter();
    assert!(u.updates.is_working());
    keys(&u.window, &[VK_ESCAPE]);
    assert!(u.updates.is_working(), "closing the dialog cancels nothing");
    u.updates.show();
    pump();
    // The keyboard is on "continue in background"; cancel comes next.
    keys(&u.window, &[VK_TAB, VK_RETURN]);
    wait("it is cancelled", || !u.updates.is_working());
    assert_eq!(u.applied(), 0);
}

#[test]
fn errors_can_be_retried() {
    let u = Update::new(FakeUpdates {
        find_error: Mutex::new(Some(UpdateError::Network("HTTP 503".into()))),
        download_error: Mutex::new(Some(UpdateError::Invalid("x".into()))),
        apply_error: Mutex::new(Some(UpdateError::Declined)),
        ..Default::default()
    });
    u.updates.check();
    std::thread::sleep(Duration::from_millis(80));
    pump();
    u.enter(); // Check again.
    u.enter(); // Download, which fails.
    u.enter(); // Download again.
    assert_eq!(u.backend.downloads.load(Ordering::SeqCst), 2);
    u.enter(); // Install, which is declined.
    wait("the prompt is declined", || u.applied() == 1 && !u.updates.is_working());
    u.enter();
    wait("the second time it works", || !u.log.borrow().is_empty());
    assert_eq!((u.applied(), u.backend.downloads.load(Ordering::SeqCst)), (2, 2));
}

#[test]
fn background_checks_tell_about_a_new_version() {
    let u = Update::new(FakeUpdates::default());
    u.window.hide();
    u.updates.check_in_background(false);
    wait("leftovers are removed", || u.backend.quiet.lock().unwrap().len() == 1);
    std::thread::sleep(Duration::from_millis(50));
    pump();
    assert!(u.log.borrow().is_empty());
    u.updates.check_in_background(true);
    wait("the notification comes although the window is hidden", || !u.log.borrow().is_empty());
    assert_eq!(*u.log.borrow(), ["new 2.1.0"]);
    // The click on the notification opens the dialog.
    u.updates.show();
    u.window.show();
    u.enter();
    assert_eq!(u.backend.downloads.load(Ordering::SeqCst), 1);
}
