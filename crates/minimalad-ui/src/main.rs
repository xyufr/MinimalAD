//! The MinimalAD desktop application.
#![windows_subsystem = "windows"]

mod about;
mod app;
mod overview;
mod parts;
mod prefs;
mod settings;
mod shell;
mod tray;
mod update;

use std::rc::Rc;
use std::time::Instant;

use minimalad_core::config::ConfigStore;
use minimalad_core::i18n::{self, Language, t};
use minimalad_installer::{Action, CommandLine, Facts, System};
use minimalad_toolkit::window::{self, Kind, Window, WindowOptions};
use minimalad_toolkit::{Size, theme};
use minimalad_win32::{OwnedHandle, wide};
use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_ICONINFORMATION, MESSAGEBOX_STYLE, MessageBoxW};
use windows::core::{PCWSTR, w};

use crate::app::App;
use crate::parts::Parts;
use crate::prefs::Prefs;
use crate::shell::{PageId, Shell};
use crate::tray::TrayIcon;

/// The Windows service, packed into this file by the build script. Empty in a build for development.
static SERVICE_PROGRAM: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/service.bin"));

fn main() {
    let started = Instant::now();
    let line = CommandLine::from_environment();
    let program = std::env::current_exe().unwrap_or_default();
    let portable_error =
        minimalad_installer::is_portable(&line, &program).then(|| minimalad_installer::activate_portable(&program).err()).flatten();
    std::process::exit(run(&line, portable_error, started));
}

fn run(line: &CommandLine, portable_error: Option<std::io::Error>, started: Instant) -> i32 {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let system = match System::of_this_pc() {
        Ok(system) => system,
        Err(error) => {
            message_box(&error.to_string(), MB_ICONERROR);
            return 1;
        }
    };
    let action = minimalad_installer::decide(line, Facts::of(&system));
    match action {
        // These run hidden with administrator rights and need no window, so they come first.
        Action::StartupSwitch => return minimalad_startup::run_helper(&arguments),
        Action::SystemCleanup => return minimalad_cleanup::run_helper(&arguments),
        Action::CheckService => {
            minimalad_installer::check_service(&system, line, !SERVICE_PROGRAM.is_empty());
            return 0;
        }
        _ => {}
    }

    let config = ConfigStore::default_location().load();
    i18n::set_language(Language::from_code(&config.language));
    match action {
        Action::NotElevated => return 5,
        Action::Execute => return minimalad_installer::execute(&system, line, SERVICE_PROGRAM).exit_code(),
        _ => {}
    }

    window::initialize();
    let prefs = Prefs::default_location();
    theme::set_theme(prefs.theme());
    if let Some(error) = portable_error {
        message_box(&error.to_string(), MB_ICONERROR);
        return 1;
    }

    // Two copies would show two icons and fight for the hotkeys. A test runs next to the installed copy.
    let _single = if line.test_instance || minimalad_core::paths::is_redirected() {
        None
    } else {
        match single_instance() {
            Some(mutex) => Some(mutex),
            None => {
                message_box(t("AlreadyRunningMsg"), MB_ICONINFORMATION);
                return 0;
            }
        }
    };

    match open(line, (*config).clone(), prefs, started) {
        Ok(app) => {
            let code = window::run();
            app.end();
            code
        }
        Err(error) => {
            message_box(&error.message(), MB_ICONERROR);
            1
        }
    }
}

fn open(
    line: &CommandLine,
    config: minimalad_core::config::MinimalAdConfig,
    prefs: Prefs,
    started: Instant,
) -> windows::core::Result<Rc<App>> {
    let app = App::start(config, prefs, started)?;
    let waker = app.main_waker();
    app.monitor.set_notifier(move || waker.sampled());
    if app.monitor.config().enabled {
        app.monitor.start()?;
    }

    let parts = Parts::new(app.clone());
    let shell = Shell::new(app.clone(), {
        let parts = parts.clone();
        Box::new(move |page| parts.make_page(page))
    });
    let size = argument("--window-size").and_then(|text| {
        let (w, h) = text.split_once('x')?;
        Some(Size { w: w.parse().ok()?, h: h.parse().ok()? })
    });
    let size = size.unwrap_or(Size { w: 1240.0, h: 820.0 });
    let options = WindowOptions {
        title: "MinimalAD".into(),
        kind: Kind::App,
        size,
        min_size: Size { w: 830.0, h: 640.0 },
        backdrop: true,
        show: false,
        ..WindowOptions::default()
    };
    app.attach_window(Window::open(options, shell)?);
    parts.set_tray(TrayIcon::new(app.clone(), parts.clone())?);

    app.load_config();
    app.refresh_telemetry();
    app.refresh_defender();
    // For screenshots of the documentation: `--page settings`.
    if let Some(page) = argument("--page").and_then(|name| PageId::from_name(&name)) {
        app.go_to.set(Some(page));
    }
    if !line.minimized {
        app.show_window();
    }
    Ok(app)
}

/// The value behind a name on the command line.
fn argument(name: &str) -> Option<String> {
    std::env::args().skip_while(|a| !a.eq_ignore_ascii_case(name)).nth(1)
}

/// `None` when the program runs already, also when it was started by another user.
fn single_instance() -> Option<OwnedHandle> {
    // SAFETY: the name is a static string. The error is read before any other call could change it.
    unsafe {
        let mutex = CreateMutexW(None, true, w!("Global\\MinimalAD.UI.SingleInstance"));
        let exists = GetLastError() == ERROR_ALREADY_EXISTS;
        let mutex = OwnedHandle::new(mutex.ok()?)?;
        (!exists).then_some(mutex)
    }
}

fn message_box(text: &str, icon: MESSAGEBOX_STYLE) {
    let text = wide(text);
    // SAFETY: both strings live during the call.
    unsafe { MessageBoxW(None, PCWSTR(text.as_ptr()), w!("MinimalAD"), icon) };
}
