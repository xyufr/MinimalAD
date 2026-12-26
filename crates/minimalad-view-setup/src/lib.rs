//! Setup and uninstall windows, and the update button and dialog of the main window.
//!
//! The shell calls [`setup::open`] for `Action::FirstRun`, [`open_requested`] for `Action::Elevate`, and
//! [`outcome::open`] for what `minimalad_installer::execute` returned. [`Updates`] lives as long as the main window.
//! All work goes through the traits in [`backend`], so that tests and pictures never install anything.

pub mod backend;
pub mod outcome;
mod parts;
pub mod setup;
pub mod uninstall;
pub mod update;

use std::sync::Arc;

use minimalad_installer::{
    CommandLine, Mode, Options, Removed, SetupError, System, run_elevated_setup, run_elevated_uninstall,
};

pub use backend::{ThisPc, UpdateTarget};
pub use setup::Choice;
pub use update::{UpdateHost, Updates};

/// Shows the window for `--install` or `--uninstall`. `finished` is called once, when it is closed.
pub fn open_requested(
    line: &CommandLine,
    service_program: &'static [u8],
    finished: impl FnOnce(Choice) + 'static,
) -> windows::core::Result<minimalad_toolkit::Window> {
    let backend = Arc::new(ThisPc::new(line, service_program));
    if line.mode == Mode::Uninstall {
        uninstall::open(backend, move || finished(Choice::Quit))
    } else {
        setup::open(backend, finished)
    }
}

/// The same for `--silent`: only the administrator prompt appears. Blocks, and returns the exit code of the program.
pub fn run_silently(line: &CommandLine) -> i32 {
    let result = if line.mode == Mode::Uninstall {
        run_elevated_uninstall(line)
    } else {
        System::of_this_pc()
            .map_err(|e| SetupError::Failed {
                step: minimalad_installer::Step::Check,
                message: e.to_string(),
                left_behind: Vec::new(),
            })
            .and_then(|system| run_elevated_setup(&Options::from_command_line(&system, line), &mut |_| {}))
            .map(|()| Removed::default())
    };
    match result {
        Ok(removed) => i32::from(!removed.left.is_empty()),
        Err(error) => error.exit_code(),
    }
}
