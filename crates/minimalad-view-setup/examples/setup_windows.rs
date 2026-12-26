//! Shows the windows of this crate without installing anything.
//! `setup_windows <page> [Light|Sunny|Dark] [en|fr|zh] [seconds]`; the pages are listed in `main`.

#[path = "../tests/fakes/mod.rs"]
mod fakes;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use fakes::{FakeSetup, FakeUpdates, failed};
use minimalad_core::i18n::{Language, set_language, t};
use minimalad_installer::{Mode, Outcome, Removed};
use minimalad_toolkit::window::{self, initialize};
use minimalad_toolkit::*;
use minimalad_update::{Signature, UpdateError};
use minimalad_view_setup::{UpdateHost, Updates, outcome, setup, uninstall};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_KEYDOWN};

const NOTES: &str = "## New\n- Taskbar monitor shows the GPU temperature\n- Treemap remembers the last folder\n\n\
## Fixed\n- Scrolling screenshots of windows with a fixed header\n- French texts that were cut off in the startup list\n\
- The recording toolbar no longer appears in its own video\n\n## Known problems\n- HDR screens are recorded in SDR\n\n\
The files are not signed. Compare the SHA-256 with the one on this page before you start them.";

/// Stands in for the main window.
struct Main {
    updates: Updates,
}

impl View for Main {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        let c = ui.colors;
        let mut area = ui.bounds();
        let mut bar = area.cut_top(window::TITLE_BAR);
        ui.drag_area(bar);
        let names = [t("ShellMinimize"), t("ShellMaximize"), t("ShellClose")];
        let used = ui.caption_buttons(rect(0.0, 0.0, bar.w, 34.0), names, true);
        bar.cut_right(used + 8.0);
        ui.label(rect(16.0, 0.0, 200.0, 48.0), "MinimalAD", widgets::TITLE, c.text);
        let mut inside = ui.card(area.inset(24.0), 16.0);
        let width = self.updates.button_width(ui);
        self.updates.button(ui, inside.cut_top(32.0).cut_right(width));
        self.updates.dialog(ui);
    }

    fn destroyed(&mut self) {
        window::quit(0);
    }
}

/// Keys that the window gets, one after the other.
fn press(window: &Window, keys: Vec<(u64, VIRTUAL_KEY)>) {
    let window = window.hwnd().0 as isize;
    std::thread::spawn(move || {
        for (wait, key) in keys {
            std::thread::sleep(Duration::from_millis(wait));
            // SAFETY: posts to the window of this example only.
            let _ = unsafe { PostMessageW(Some(HWND(window as _)), WM_KEYDOWN, WPARAM(key.0.into()), LPARAM(0)) };
        }
    });
}

fn main() -> windows::core::Result<()> {
    initialize();
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let argument = |i: usize| arguments.get(i).map_or("", String::as_str);
    theme::set_theme(Theme::from_name(argument(1)).unwrap_or_default());
    set_language(Language::from_code(argument(2)));
    let quit = |choice: setup::Choice| {
        println!("{choice:?}");
        window::quit(0);
    };
    let slow = Duration::from_millis(400);
    let page = argument(0);
    let window = match page {
        "setup" => setup::open(Arc::new(FakeSetup::default()), quit)?,
        "upgrade" => {
            setup::open(Arc::new(FakeSetup { upgrade: true, has_service: false, ..Default::default() }), quit)?
        }
        "problem" => {
            let (window, view) = setup::open_with(setup::window_options(), Arc::new(FakeSetup::default()), quit)?;
            view.borrow_mut().picked(std::path::Path::new(r"C:\Users\Public"));
            window
        }
        "declined" | "installing" | "installed" | "failed" | "left" => {
            let error = match page {
                "declined" => Some(minimalad_installer::SetupError::Declined),
                "failed" => Some(failed(&[])),
                "left" => Some(failed(&[
                    r"C:\Program Files\MinimalAD\MinimalAD.exe: access denied",
                    "service start: timeout",
                ])),
                _ => None,
            };
            let pause = if page == "installing" { slow } else { Duration::ZERO };
            let backend = FakeSetup { error: Mutex::new(error), pause, ..Default::default() };
            let window = setup::open(Arc::new(backend), quit)?;
            press(&window, vec![(700, VK_RETURN)]);
            window
        }
        "uninstall" => uninstall::open(Arc::new(FakeSetup::default()), || window::quit(0))?,
        "purge" | "ask" | "uninstalling" | "uninstalled" | "remains" | "restart" => {
            let left = if page == "remains" {
                vec![
                    r"C:\Program Files\MinimalAD: contains other files".into(),
                    "service: is marked for deletion".into(),
                ]
            } else {
                Vec::new()
            };
            let removed = Removed { left, at_restart: matches!(page, "remains" | "restart") };
            let pause = if page == "uninstalling" { slow * 20 } else { Duration::ZERO };
            let window =
                uninstall::open(Arc::new(FakeSetup { removed, pause, ..Default::default() }), || window::quit(0))?;
            let keys = match page {
                "purge" => vec![VK_TAB, VK_TAB, VK_DOWN, VK_SPACE],
                "ask" => vec![VK_TAB, VK_TAB, VK_DOWN, VK_SPACE, VK_TAB, VK_RETURN],
                _ => vec![VK_TAB, VK_TAB, VK_TAB, VK_RETURN],
            };
            press(&window, keys.into_iter().map(|k| (150, k)).collect());
            window
        }
        "outcome" => outcome::open(
            Outcome { mode: Mode::Update, result: Err(failed(&[])), removed: Default::default() },
            || window::quit(0),
        )?,
        _ => {
            let mut fake = FakeUpdates { notes: NOTES.into(), ..Default::default() };
            let busy = Rc::new(Cell::new(page == "busy"));
            let mut keys = 0;
            match page {
                "checking" => fake.pause = slow,
                "latest" => fake.nothing_new = true,
                "offline" => fake.find_error = Mutex::new(Some(UpdateError::Network("HTTP 503".into()))),
                "available" => {}
                "downloading" => (fake.stop_at, keys) = (Some(43), 1),
                "ready" => keys = 1,
                "signed" => {
                    keys = 1;
                    fake.installed = false;
                    let name = "Example Software GmbH".to_owned();
                    fake.signature = Signature::Valid { signer: name.clone(), subject: name };
                }
                "broken" => {
                    keys = 1;
                    let text = "The downloaded file does not match the published SHA-256.";
                    fake.download_error = Mutex::new(Some(UpdateError::Invalid(text.into())));
                }
                "busy" | "leaving" => keys = 2,
                "approving" => (fake.apply_pause, keys) = (slow * 30, 2),
                "replaced" => (fake.installed, keys) = (false, 2),
                _ => {
                    eprintln!("Unknown page.");
                    return Ok(());
                }
            }
            let host = UpdateHost {
                new_version: Rc::new(|v| println!("new version {v}")),
                is_busy: Rc::new(move || busy.get()),
                exit: Rc::new(|| println!("exit")),
                restart: Rc::new(|| println!("restart")),
            };
            let updates = Updates::with(Arc::new(fake), host);
            let options = WindowOptions {
                title: "MinimalAD".into(),
                size: Size { w: 830.0, h: 640.0 },
                backdrop: true,
                ..Default::default()
            };
            let window = Window::open(options, Rc::new(RefCell::new(Main { updates: updates.clone() })))?;
            updates.check();
            press(&window, (0..keys).map(|i| (600 + i * 900, VK_RETURN)).collect());
            window
        }
    };
    if let Ok(seconds) = argument(3).parse() {
        let (ui, window) = (UiHandle::current(), window.hwnd().0 as isize);
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(seconds));
            ui.post(move || {
                // SAFETY: closes the window of this example on its own thread.
                let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::DestroyWindow(HWND(window as _)) };
                window::quit(0);
            });
        });
    }
    std::process::exit(run());
}
