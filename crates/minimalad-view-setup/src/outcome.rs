//! Shows how the process with administrator rights ended, when nobody else does.

use std::cell::RefCell;
use std::rc::Rc;

use minimalad_core::i18n::t;
use minimalad_installer::{CommandLine, Mode, Outcome, Removed, SetupError};
use minimalad_toolkit::widgets::RowButton;
use minimalad_toolkit::{Ui, View, Window, WindowOptions, defer};
use windows::Win32::UI::Input::KeyboardAndMouse::VK_ESCAPE;

use crate::parts::{self, error_page, frame, success};
use crate::setup::focus_first;

/// Whether the user has to see it. A window that started the helper shows the result itself, and after a successful
/// update the new version opens anyway.
pub fn is_needed(line: &CommandLine, outcome: &Outcome) -> bool {
    let quiet_success = outcome.mode == Mode::Update && outcome.result.is_ok();
    !line.silent && !line.helper && !quiet_success
}

pub struct OutcomeView {
    mode: Mode,
    result: Result<(), SetupError>,
    removed: Removed,
    finished: Option<Box<dyn FnOnce()>>,
    window: Option<Window>,
}

/// Opens the window. `finished` is called once after it is closed.
pub fn open(outcome: Outcome, finished: impl FnOnce() + 'static) -> windows::core::Result<Window> {
    open_with(window_options(), outcome, finished)
}

pub fn window_options() -> WindowOptions {
    parts::window_options("MinimalAD", 340.0)
}

pub fn open_with(
    options: WindowOptions,
    outcome: Outcome,
    finished: impl FnOnce() + 'static,
) -> windows::core::Result<Window> {
    let view = Rc::new(RefCell::new(OutcomeView {
        mode: outcome.mode,
        result: outcome.result,
        removed: outcome.removed,
        finished: Some(Box::new(finished)),
        window: None,
    }));
    let window = Window::open(options, view.clone())?;
    view.borrow_mut().window = Some(window.clone());
    Ok(window)
}

impl OutcomeView {
    fn finish(&mut self) {
        if let Some(finished) = self.finished.take() {
            let window = self.window.clone();
            defer(move || {
                if let Some(window) = window {
                    window.close();
                }
                finished();
            });
        }
    }
}

impl View for OutcomeView {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        let (mut area, buttons) = frame(ui, "MinimalAD");
        match &self.result {
            Err(error) => {
                let title = match self.mode {
                    Mode::Uninstall => "UninstallFailed",
                    Mode::Update => "SetupUpdateFailed",
                    _ => "SetupFailed",
                };
                error_page(ui, area, t(title), error);
            }
            Ok(()) => {
                if self.mode == Mode::Uninstall {
                    crate::uninstall::result(ui, &mut area, &self.removed, "");
                } else {
                    success(ui, area, t("SetupDone"), "");
                }
            }
        }
        focus_first(ui, "close");
        let clicked = ui.dialog_buttons(buttons, &[RowButton::new("close", t("ShellClose")).primary()]).is_some();
        if clicked || ui.take_key(|k| k.plain(VK_ESCAPE)) {
            self.finish();
        }
    }

    fn close(&mut self, _: &Window) -> bool {
        self.finish();
        false
    }

    fn destroyed(&mut self) {
        self.finish();
    }
}
