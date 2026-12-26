//! Shows the page with a temporary data folder and without a service.
//! `security <scan|threats|running|quarantine|ask|engine|dev|audit> [theme] [language] [seconds] [width] [height]`

#[path = "../tests/support/mod.rs"]
mod support;

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use minimalad_core::i18n::{Language, set_language};
use minimalad_toolkit::window::initialize;
use minimalad_toolkit::*;
use minimalad_view_security::{Host, Section};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::{DestroyWindow, PostMessageW, WM_KEYDOWN};

fn main() -> windows::core::Result<()> {
    support::folder();
    initialize();
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let argument = |i: usize| arguments.get(i).map_or("", String::as_str);
    let number = |i: usize, default: f32| argument(i).parse().unwrap_or(default);
    theme::set_theme(Theme::from_name(argument(1)).unwrap_or_default());
    set_language(Language::from_code(argument(2)));

    let shell = Rc::new(RefCell::new(support::Shell::new()));
    let options = WindowOptions {
        title: "MinimalAD security".into(),
        size: Size { w: number(4, 1040.0), h: number(5, 768.0) },
        ..Default::default()
    };
    let window = Window::open(options, shell.clone())?;
    let mut keys = Vec::new();
    {
        let mut shell = shell.borrow_mut();
        let find = |threats| {
            let nothing = AtomicBool::new(false);
            let folder = support::sample(threats);
            shell.app.client().scan_directory(&folder, &nothing, &mut |_| {}).unwrap();
        };
        match argument(0) {
            "scan" => shell.antivirus.scan(&support::sample(0)),
            "threats" => shell.antivirus.scan(&support::sample(3)),
            // Reads only. With the built-in rules nothing in there is a threat.
            "running" => shell.antivirus.scan(std::path::Path::new(r"C:\Windows\WinSxS")),
            section @ ("quarantine" | "ask") => {
                find(3);
                shell.page.show(Section::Quarantine);
                if section == "ask" {
                    keys = vec![VK_TAB; 7];
                    keys.extend([VK_DOWN, VK_DELETE]);
                }
            }
            "engine" => shell.page.show(Section::Engine),
            "dev" => shell.page.show(Section::DevTools),
            "audit" => shell.page.show(Section::Audit),
            _ => {}
        }
    }
    window.refresh();
    let (hwnd, seconds, ui) = (window.hwnd().0 as isize, number(3, 0.0), UiHandle::current());
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(600));
        for key in keys {
            // SAFETY: posts to the window of this example only.
            let _ = unsafe { PostMessageW(Some(HWND(hwnd as _)), WM_KEYDOWN, WPARAM(key.0.into()), LPARAM(0)) };
            std::thread::sleep(Duration::from_millis(60));
        }
        if seconds > 0.0 {
            std::thread::sleep(Duration::from_secs_f32(seconds));
            ui.post(move || {
                // SAFETY: closes the window of this program on its own thread.
                let _ = unsafe { DestroyWindow(HWND(hwnd as _)) };
            });
        }
    });
    let code = run();
    shell.borrow().antivirus.cancel();
    let _ = std::fs::remove_dir_all(support::folder());
    std::process::exit(code);
}
