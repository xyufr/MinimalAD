//! The MinimalAD desktop application.
#![windows_subsystem = "windows"]

mod about;
mod app;
mod hosts;
mod log;
mod overview;
mod parts;
mod prefs;
mod settings;
mod shell;
mod tray;
mod update;

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use minimalad_core::config::ConfigStore;
use minimalad_core::i18n::{self, Language, t};
use minimalad_installer::{Action, CommandLine, Facts, Mode, System};
use minimalad_toolkit::renderer::gpu::Gpu;
use minimalad_toolkit::window::{self, Kind, Window, WindowOptions};
use minimalad_toolkit::{Size, theme};
use minimalad_view_monitor::CountingAllocator;
use minimalad_view_setup::{Choice, ThisPc, UpdateTarget};
use minimalad_win32::{OwnedHandle, wide};
use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError};
use windows::Win32::System::Threading::{CreateMutexW, GetCurrentProcess, TerminateProcess};
use windows::Win32::UI::WindowsAndMessaging::{
    MB_ICONERROR, MB_ICONINFORMATION, MESSAGEBOX_STYLE, MessageBoxW, WM_ENDSESSION, WM_HOTKEY,
};
use windows::core::{PCWSTR, w};

use crate::app::App;
use crate::parts::Parts;
use crate::prefs::Prefs;
use crate::shell::{PageId, Shell};

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

/// The Windows service, packed into this file by the build script. Empty in a build for development.
static SERVICE_PROGRAM: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/service.bin"));

fn main() {
    let started = Instant::now();
    let line = CommandLine::from_environment();
    let program = std::env::current_exe().unwrap_or_default();
    let portable_error = minimalad_installer::is_portable(&line, &program)
        .then(|| minimalad_installer::activate_portable(&program).err())
        .flatten();
    if line.mode == Mode::Run {
        log::start(line.minimized);
    }
    // The windows in the background draw without the graphics device, which would cost about 50 MB.
    if line.mode == Mode::Run && !line.minimized {
        Gpu::prepare();
    }
    let code = run(&line, portable_error, started);
    if !Gpu::end_preparation() {
        // The usual end would wait for the driver, too.
        // SAFETY: nothing of this process is needed any more.
        let _ = unsafe { TerminateProcess(GetCurrentProcess(), code as u32) };
    }
    std::process::exit(code);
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
        Action::Execute => {
            let outcome = minimalad_installer::execute(&system, line, SERVICE_PROGRAM);
            let code = outcome.exit_code();
            if minimalad_view_setup::outcome::is_needed(line, &outcome) {
                window::initialize();
                theme::set_theme(Prefs::default_location().theme());
                if minimalad_view_setup::outcome::open(outcome, || window::quit(0)).is_ok() {
                    window::run();
                }
            }
            return code;
        }
        Action::Elevate if line.silent => return minimalad_view_setup::run_silently(line),
        _ => {}
    }

    window::initialize();
    let prefs = Prefs::default_location();
    theme::set_theme(prefs.theme());
    if let Some(error) = portable_error {
        message_box(&error.to_string(), MB_ICONERROR);
        return 1;
    }

    if matches!(action, Action::FirstRun | Action::Elevate) {
        match ask_for_setup(line, action) {
            Ok(Choice::RunWithoutInstalling) => {}
            Ok(Choice::Start(program)) => {
                minimalad_installer::start_unelevated(&program);
                return 0;
            }
            Ok(Choice::Quit) => return 0,
            Err(error) => {
                message_box(&error.message(), MB_ICONERROR);
                return 1;
            }
        }
    }

    // Two copies would show two icons and fight for the hotkeys. A test runs next to the installed copy.
    let single = if line.test_instance || minimalad_core::paths::is_redirected() {
        None
    } else {
        match single_instance() {
            Some(mutex) => Some(mutex),
            // Started by Windows a second time. Nobody asked for it, so nobody has to read about it.
            None if line.minimized => return 0,
            None => {
                message_box(t("AlreadyRunningMsg"), MB_ICONINFORMATION);
                return 0;
            }
        }
    };

    log::step("open");
    let (code, restart) = match open(line, (*config).clone(), prefs, UpdateTarget::of(&system), started) {
        Ok((app, parts)) => {
            log::watch(app.window.borrow().as_ref().map(Window::hwnd));
            let code = window::run();
            log::watch(None);
            log::write(format!("ends with code {code}"));
            parts.end();
            app.end();
            (code, app.restart.get())
        }
        Err(error) => {
            message_box(&error.message(), MB_ICONERROR);
            (1, false)
        }
    };
    // The next copy may only start when this one has given up its name.
    drop(single);
    if restart && let Ok(program) = std::env::current_exe() {
        let _ = std::process::Command::new(program).spawn();
    }
    code
}

/// Shows the setup or uninstall window until the user has decided.
fn ask_for_setup(line: &CommandLine, action: Action) -> windows::core::Result<Choice> {
    let choice = Rc::new(RefCell::new(Choice::Quit));
    let slot = choice.clone();
    let finished = move |chosen| {
        *slot.borrow_mut() = chosen;
        window::quit(0);
    };
    let _window = if action == Action::FirstRun {
        minimalad_view_setup::setup::open(Arc::new(ThisPc::new(line, SERVICE_PROGRAM)), finished)?
    } else {
        minimalad_view_setup::open_requested(line, SERVICE_PROGRAM, finished)?
    };
    window::run();
    let choice = choice.borrow().clone();
    Ok(choice)
}

fn open(
    line: &CommandLine,
    config: minimalad_core::config::MinimalAdConfig,
    prefs: Prefs,
    target: UpdateTarget,
    started: Instant,
) -> windows::core::Result<(Rc<App>, Rc<Parts>)> {
    let app = App::start(config, prefs)?;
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
    {
        let mut shell = shell.borrow_mut();
        let (parts, app) = (Rc::downgrade(&parts), Rc::downgrade(&app));
        shell.on_message = Some(Box::new(move |message, wparam, _| {
            let Some(parts) = parts.upgrade() else { return };
            match message {
                WM_ENDSESSION if wparam.0 != 0 => parts.session_ends(),
                WM_HOTKEY => parts.hotkey(wparam.0),
                _ => {}
            }
        }));
        // Without a window, the start ends below.
        let mut is_first = !line.minimized;
        shell.on_frame = Some(Box::new(move |frame| {
            if let Some(app) = app.upgrade()
                && let Some(counters) = &*app.counters.borrow()
            {
                if std::mem::take(&mut is_first) {
                    log::write("first picture shown".into());
                    counters.startup(started.elapsed());
                }
                counters.frame(frame);
            }
        }));
    }
    log::step("main window");
    app.attach_window(Window::open(options, shell.clone())?);
    log::step("tray, monitor and shortcuts");
    parts.start(&shell)?;
    log::step("update check and requests");
    if !line.test_instance {
        parts.report_hotkeys();
        // The switch of an earlier version did not see the entry of the installation and added a second one.
        if !minimalad_core::paths::is_redirected()
            && let Err(error) = minimalad_startup::Autostart::default().remove_duplicate()
        {
            app.set_status(error.message());
        }
    }
    update::start(&app, &parts, target);

    app.load_config();
    app.refresh_telemetry();
    app.refresh_defender();
    // For screenshots of the documentation: `--page settings`.
    if let Some(page) = argument("--page").and_then(|name| PageId::from_name(&name)) {
        app.go_to.set(Some(page));
    }
    if !line.minimized {
        log::step("show");
        app.show_window();
    } else if let Some(counters) = &*app.counters.borrow() {
        counters.startup(started.elapsed());
    }
    if line.show_performance {
        parts.keep_performance_open();
    }
    Ok((app, parts))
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
