//! The window for `--uninstall`, which the settings of Windows start.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use minimalad_core::i18n::t;
use minimalad_core::tf;
use minimalad_installer::{Removed, SetupError};
use minimalad_toolkit::ui::NodeInfo;
use minimalad_toolkit::widgets::{BODY, CARD_RADIUS, RowButton, SMALL};
use minimalad_toolkit::{
    ButtonKind, Color, Prompt, Rect, Role, Task, Ui, View, Window, WindowOptions, defer, icons, rect,
};
use windows::Win32::UI::Input::KeyboardAndMouse::VK_ESCAPE;

use crate::backend::SetupBackend;
use crate::parts::{self, Tone, frame, heading, list, status_line, success};
use crate::setup::{focus_first, no_thread, working};

enum Page {
    Confirm,
    Working,
    Done(Removed),
    Failed(SetupError),
}

pub struct UninstallView {
    backend: Arc<dyn SetupBackend>,
    page: Page,
    folder: String,
    purge: bool,
    /// Deleting the data is asked about once more.
    asking: bool,
    declined: bool,
    work: Task<Result<Removed, SetupError>>,
    finished: Option<Box<dyn FnOnce()>>,
    window: Option<Window>,
}

/// Opens the window. `finished` is called once after it is closed.
pub fn open(backend: Arc<dyn SetupBackend>, finished: impl FnOnce() + 'static) -> windows::core::Result<Window> {
    open_with(window_options(), backend, finished).map(|(window, _)| window)
}

pub fn window_options() -> WindowOptions {
    parts::window_options(t("UninstallTitle"), 470.0)
}

/// For tests: with other window options, and with access to the view.
pub fn open_with(
    options: WindowOptions,
    backend: Arc<dyn SetupBackend>,
    finished: impl FnOnce() + 'static,
) -> windows::core::Result<(Window, Rc<RefCell<UninstallView>>)> {
    let folder = backend.options().install_dir.display().to_string();
    let view = Rc::new(RefCell::new(UninstallView {
        backend,
        page: Page::Confirm,
        folder,
        purge: false,
        asking: false,
        declined: false,
        work: Task::default(),
        finished: Some(Box::new(finished)),
        window: None,
    }));
    let window = Window::open(options, view.clone())?;
    view.borrow_mut().window = Some(window.clone());
    Ok((window, view))
}

impl UninstallView {
    pub fn deletes_data(&self) -> bool {
        self.purge
    }

    fn uninstall(&mut self, ui: &Ui<'_>) {
        self.declined = false;
        self.page = Page::Working;
        let (backend, purge) = (self.backend.clone(), self.purge);
        self.work.start(ui.waker(), move || backend.uninstall(purge));
        if !self.work.is_running() {
            self.page = Page::Failed(no_thread());
        }
    }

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

    fn confirm_page(&mut self, ui: &mut Ui<'_>, mut area: Rect, buttons: Rect) {
        let c = ui.colors;
        let text = tf!("UninstallFolderFmt", &self.folder);
        heading(ui, &mut area, Tone::Neutral, icons::TRASH, t("UninstallTitle"), &text);
        area.cut_top(20.0);
        for (index, (title, hint)) in
            [("UninstallKeep", "UninstallKeepHint"), ("UninstallPurge", "UninstallPurgeHint")].into_iter().enumerate()
        {
            let height = 46.0 + ui.measure(t(hint), &SMALL.wrapped(), area.w - 60.0).h;
            let selected = self.purge == (index == 1);
            if choice(ui, index, area.cut_top(height), t(title), t(hint), selected) {
                self.purge = index == 1;
            }
            area.cut_top(12.0);
        }
        if self.declined {
            status_line(ui, area, icons::INFO, t("ShellAdminDeclined"), c.warn_text);
        } else {
            status_line(ui, area, icons::ADMIN, t("SetupNeedsApproval"), c.text_muted);
        }
        let kind = if self.purge { ButtonKind::Danger } else { ButtonKind::Primary };
        let row = [
            RowButton::new("cancel", t("SetupCancel")),
            RowButton::new("uninstall", t("UninstallButton")).kind(kind).icon(icons::ADMIN),
        ];
        // Enter must not remove anything by accident.
        focus_first(ui, "cancel");
        match ui.dialog_buttons(buttons, &row) {
            Some(0) => self.finish(),
            Some(_) if self.purge => self.asking = true,
            Some(_) => self.uninstall(ui),
            None => {}
        }
        if self.asking {
            let prompt =
                Prompt::confirm(t("UninstallAskTitle"), t("UninstallAskText"), t("UninstallAskYes"), t("SetupCancel"))
                    .destructive();
            if let Some(answer) = ui.prompt("purge", &prompt) {
                self.asking = false;
                if answer == 0 {
                    self.uninstall(ui);
                }
            }
        }
    }
}

/// One of several cards of which one is chosen.
fn choice(ui: &mut Ui<'_>, index: usize, area: Rect, title: &str, hint: &str, selected: bool) -> bool {
    let c = ui.colors;
    let area = area.snapped(ui.scale);
    let info = NodeInfo::new(Role::RadioButton, format!("{title}. {hint}")).selected(selected).group("data");
    let response = ui.interact(("choice", index).into(), area, info);
    let border = if selected || response.hovered { c.accent_text } else { c.card_border };
    ui.scene.rounded(area, CARD_RADIUS, c.card, Some((if selected { 1.5 } else { 1.0 }, border)));
    let ring = rect(area.x + 16.0, area.y + 16.0, 18.0, 18.0).snapped(ui.scale);
    if selected {
        ui.scene.ellipse(ring, c.accent, None);
        ui.scene.ellipse(ring.inset(5.0), c.on_accent, None);
    } else {
        ui.scene.ellipse(ring, Color::TRANSPARENT, Some((1.0, c.text_muted)));
    }
    let width = area.w - 60.0;
    ui.label(rect(area.x + 46.0, area.y + 14.0, width, 20.0), title, BODY.weight(600), c.text);
    ui.paragraph(rect(area.x + 46.0, area.y + 35.0, width, 0.0), hint, SMALL, c.text_secondary);
    ui.focus_ring(&response, CARD_RADIUS);
    response.clicked
}

/// The end of a successful removal. `kept` says what became of the data.
pub(crate) fn result(ui: &mut Ui<'_>, area: &mut Rect, removed: &Removed, kept: &str) {
    let clean = removed.left.is_empty();
    if clean && !removed.at_restart {
        return success(ui, *area, t("UninstallDone"), kept);
    }
    let (tone, icon) = if clean { (Tone::Good, icons::COMPLETED) } else { (Tone::Neutral, icons::INFO) };
    heading(ui, area, tone, icon, t("UninstallDone"), kept);
    area.cut_top(16.0);
    if removed.at_restart {
        let c = ui.colors;
        let used = ui.notice(*area, icons::INFO, t("UninstallAtRestart"), c.info, c.info_text);
        area.cut_top(used + 16.0);
    }
    if !clean {
        list(ui, *area, t("UninstallLeft"), &removed.left);
    }
}

impl View for UninstallView {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        match self.work.poll() {
            Some(Ok(removed)) => self.page = Page::Done(removed),
            Some(Err(SetupError::Declined)) => {
                self.page = Page::Confirm;
                self.declined = true;
            }
            Some(Err(error)) => self.page = Page::Failed(error),
            None => {}
        }
        let (mut area, buttons) = frame(ui, t("UninstallTitle"));
        match &self.page {
            Page::Confirm => self.confirm_page(ui, area, buttons),
            Page::Working => working(ui, area, t("UninstallRunning"), t("UninstallRunningText"), None),
            Page::Done(removed) => {
                let kept = t(if self.purge { "UninstallDonePurged" } else { "UninstallDoneKept" });
                result(ui, &mut area, removed, kept);
                focus_first(ui, "close");
                if ui.dialog_buttons(buttons, &[RowButton::new("close", t("ShellClose")).primary()]).is_some() {
                    self.finish();
                }
            }
            Page::Failed(error) => {
                parts::error_page(ui, area, t("UninstallFailed"), error);
                let row = [
                    RowButton::new("close", t("ShellClose")),
                    RowButton::new("retry", t("SetupRetry")).primary().icon(icons::REFRESH),
                ];
                focus_first(ui, "close");
                match ui.dialog_buttons(buttons, &row) {
                    Some(0) => self.finish(),
                    Some(_) => self.page = Page::Confirm,
                    None => {}
                }
            }
        }
        if !matches!(self.page, Page::Working) && ui.take_key(|k| k.plain(VK_ESCAPE)) {
            self.finish();
        }
    }

    fn close(&mut self, _: &Window) -> bool {
        if !matches!(self.page, Page::Working) {
            self.finish();
        }
        false
    }

    fn destroyed(&mut self) {
        self.finish();
    }
}
