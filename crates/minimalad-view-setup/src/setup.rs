//! The setup window: options, progress, and the result.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use minimalad_core::i18n::t;
use minimalad_core::tf;
use minimalad_installer::{Options, PROGRAM_NAME, Plan, SetupError, Step};
use minimalad_toolkit::dialogs::{FileQuery, pick_folder};
use minimalad_toolkit::text_box::TextOptions;
use minimalad_toolkit::widgets::{BODY, CONTROL_HEIGHT, RowButton, SMALL, TITLE};
use minimalad_toolkit::{Rect, Task, TextStyle, Ui, View, Window, WindowOptions, defer, icons, rect};
use windows::Win32::UI::Input::KeyboardAndMouse::VK_ESCAPE;

use crate::backend::SetupBackend;
use crate::parts::{self, frame, size_text, status_line, success};

/// What the user wants when the window closes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Choice {
    /// Go on in this process and change nothing on the PC.
    RunWithoutInstalling,
    /// Start this program, which was just installed, without administrator rights, and exit.
    Start(PathBuf),
    Quit,
}

/// How long the path has to stay the same before the disk is looked at.
const TYPING_PAUSE: Duration = Duration::from_millis(250);

enum Page {
    Options,
    Working(Option<Step>),
    Done,
    Failed(SetupError),
}

type Finished = Box<dyn FnOnce(Choice)>;
type Checked = (PathBuf, bool, Result<Plan, SetupError>);

pub struct SetupView {
    backend: Arc<dyn SetupBackend>,
    page: Page,
    path: String,
    service: bool,
    startup: bool,
    has_service: bool,
    /// The verdict on `path` and `service`, when it is known.
    plan: Option<Result<Plan, SetupError>>,
    check: Task<Checked>,
    changed: Option<Instant>,
    /// The administrator prompt was declined just now.
    declined: bool,
    work: Task<Result<(), SetupError>>,
    steps: Option<Receiver<Step>>,
    first_frame: bool,
    finished: Option<Finished>,
    window: Option<Window>,
    me: Weak<RefCell<Self>>,
}

/// Opens the window. `finished` is called once after it is closed.
pub fn open(backend: Arc<dyn SetupBackend>, finished: impl FnOnce(Choice) + 'static) -> windows::core::Result<Window> {
    open_with(window_options(), backend, finished).map(|(window, _)| window)
}

pub fn window_options() -> WindowOptions {
    parts::window_options(t("SetupTitle"), 556.0)
}

/// For tests: with other window options, and with access to the view.
pub fn open_with(
    options: WindowOptions,
    backend: Arc<dyn SetupBackend>,
    finished: impl FnOnce(Choice) + 'static,
) -> windows::core::Result<(Window, Rc<RefCell<SetupView>>)> {
    let view = Rc::new_cyclic(|me| RefCell::new(SetupView::new(backend, Box::new(finished), me.clone())));
    let window = Window::open(options, view.clone())?;
    view.borrow_mut().window = Some(window.clone());
    Ok((window, view))
}

impl SetupView {
    fn new(backend: Arc<dyn SetupBackend>, finished: Finished, me: Weak<RefCell<Self>>) -> Self {
        let options = backend.options();
        let has_service = backend.has_service();
        Self {
            page: Page::Options,
            path: options.install_dir.display().to_string(),
            service: options.install_service && has_service,
            startup: options.start_with_windows,
            has_service,
            plan: None,
            check: Task::default(),
            changed: None,
            declined: false,
            work: Task::default(),
            steps: None,
            first_frame: true,
            finished: Some(finished),
            window: None,
            me,
            backend,
        }
    }

    /// Whether the options can be installed as they are.
    pub fn is_ready(&self) -> bool {
        matches!((&self.page, &self.plan), (Page::Options, Some(Ok(_))))
    }

    pub fn path(&self) -> &str {
        &self.path
    }

    fn options(&self) -> Options {
        Options {
            install_dir: self.path.trim().into(),
            install_service: self.service,
            start_with_windows: self.startup,
            expect_sha256: None,
        }
    }

    fn changed(&mut self, now: Option<Instant>) {
        self.plan = None;
        self.declined = false;
        self.changed = now;
    }

    /// Looks at the folder in the background, once the user stops typing.
    fn judge(&mut self, ui: &mut Ui<'_>) {
        if let Some((path, service, result)) = self.check.poll()
            && path == Path::new(self.path.trim())
            && service == self.service
        {
            self.plan = Some(result);
        }
        if self.plan.is_some() || self.check.is_running() {
            return;
        }
        let waited = self.changed.map_or(TYPING_PAUSE, |c| ui.now().saturating_duration_since(c));
        if waited < TYPING_PAUSE {
            ui.repaint_after(TYPING_PAUSE - waited);
            return;
        }
        let (backend, options) = (self.backend.clone(), self.options());
        self.check.start(ui.waker(), move || {
            let result = backend.plan(&options);
            (options.install_dir, options.install_service, result)
        });
    }

    fn install(&mut self, ui: &Ui<'_>) {
        self.declined = false;
        let (sender, receiver) = channel();
        self.steps = Some(receiver);
        self.page = Page::Working(None);
        let (backend, options, waker) = (self.backend.clone(), self.options(), ui.waker().clone());
        self.work.start(ui.waker(), move || {
            backend.install(&options, &mut |step| {
                let _ = sender.send(step);
                waker.wake();
            })
        });
        if !self.work.is_running() {
            self.page = Page::Failed(no_thread());
        }
    }

    fn follow_work(&mut self) {
        if let (Page::Working(step), Some(steps)) = (&mut self.page, &self.steps)
            && let Some(newest) = steps.try_iter().last()
        {
            *step = Some(newest);
        }
        match self.work.poll() {
            Some(Ok(())) => self.page = Page::Done,
            Some(Err(SetupError::Declined)) => {
                self.page = Page::Options;
                self.first_frame = true;
                self.changed(None);
                self.declined = true;
            }
            Some(Err(error)) => self.page = Page::Failed(error),
            None => {}
        }
    }

    fn finish(&mut self, choice: Choice) {
        if let Some(finished) = self.finished.take() {
            let window = self.window.clone();
            defer(move || {
                if let Some(window) = window {
                    window.close();
                }
                finished(choice);
            });
        }
    }

    fn browse(&self, ui: &Ui<'_>) {
        let (me, owner, current) = (self.me.clone(), ui.hwnd(), self.path.clone());
        defer(move || {
            // A folder that does not exist yet cannot be shown, but one above it can.
            let folder = Path::new(current.trim()).ancestors().find(|a| a.is_dir()).map(Path::to_path_buf);
            let query = FileQuery { title: t("SetupPickFolder"), folder: folder.as_deref(), ..Default::default() };
            let picked = pick_folder(Some(owner), &query);
            if let (Some(folder), Some(view)) = (picked, me.upgrade()) {
                let window = {
                    let mut view = view.borrow_mut();
                    view.picked(&folder);
                    view.window.clone()
                };
                if let Some(window) = window {
                    window.refresh();
                }
            }
        });
    }

    /// People choose where the program folder goes. An existing installation is taken as it is.
    pub fn picked(&mut self, folder: &Path) {
        let named = folder.file_name().is_some_and(|n| n.eq_ignore_ascii_case("MinimalAD"));
        let ours = named || folder.join(PROGRAM_NAME).is_file();
        self.path = if ours { folder.to_path_buf() } else { folder.join("MinimalAD") }.display().to_string();
        self.changed(None);
    }

    fn options_page(&mut self, ui: &mut Ui<'_>, mut area: Rect, buttons: Rect) {
        self.judge(ui);
        let c = ui.colors;

        let mut head = area.cut_top(56.0);
        let logo = head.cut_left(56.0);
        ui.logo(logo);
        head.cut_left(16.0);
        head.cut_top(4.0);
        ui.label(head.cut_top(28.0), "MinimalAD", TextStyle::size(22.0).weight(600), c.text);
        ui.label(head.cut_top(20.0), tf!("ShellAboutVersionFmt", minimalad_core::VERSION), BODY, c.text_secondary);
        area.cut_top(16.0);

        let mut inside = ui.card(area.cut_top(152.0), 16.0);
        ui.label(inside.cut_top(20.0), t("SetupFolder"), TITLE, c.text);
        inside.cut_top(8.0);
        let mut line = inside.cut_top(CONTROL_HEIGHT);
        let width = ui.button_width(t("SetupBrowse"), Some(icons::FOLDER_OPEN));
        let browse = line.cut_right(width);
        line.cut_right(8.0);
        let problem = matches!(self.plan, Some(Err(_)));
        let options = TextOptions { invalid: problem, ..TextOptions::default() };
        let response = ui.text_box_with("path", line, t("SetupFolder"), &mut self.path, options);
        if response.changed {
            self.changed(Some(ui.now()));
        }
        if ui.button("browse", browse, Some(icons::FOLDER_OPEN), t("SetupBrowse"), Default::default()).clicked {
            self.browse(ui);
        }
        inside.cut_top(10.0);
        match &self.plan {
            None => {
                status_line(ui, inside, icons::SEARCH, t("SetupChecking"), c.text_muted);
            }
            Some(Err(error)) => {
                status_line(ui, inside, icons::WARNING, &parts::error_text(error), c.danger_text);
            }
            Some(Ok(plan)) => {
                let needed = size_text(plan.bytes_needed);
                let space = match plan.bytes_free {
                    Some(free) => tf!("SetupSpaceFmt", needed, size_text(free)),
                    None => tf!("SetupNeedsFmt", needed),
                };
                let used = status_line(ui, inside, icons::DISK, &space, c.text_secondary);
                inside.cut_top(used + 4.0);
                if let Some(installed) = &plan.upgrade_from {
                    let version = installed.version.map_or_else(|| "?".to_owned(), |v| v.to_string());
                    status_line(ui, inside, icons::REFRESH, &tf!("SetupUpgradeFmt", version), c.accent_text);
                }
            }
        }
        area.cut_top(16.0);

        let mut inside = ui.card(area.cut_top(136.0), 16.0);
        let row = inside.cut_top(44.0);
        let removes = !self.service && matches!(&self.plan, Some(Ok(plan)) if plan.existing_service);
        let (hint, color) = match (self.has_service, removes) {
            (_, true) => (t("SetupServiceRemoved"), c.warn_text),
            (false, _) => (t("SetupServiceMissing"), c.warn_text),
            _ => (t("SetupServiceHint"), c.text_secondary),
        };
        if ui.enabled(self.has_service, |ui| option_row(ui, "service", row, &mut self.service, t("SetupService"))) {
            self.changed(None);
        }
        ui.label(rect(row.x, row.y + 22.0, row.w - 56.0, 20.0), hint, SMALL, color);
        inside.cut_top(8.0);
        ui.separator(inside.cut_top(8.0));
        let row = inside.cut_top(44.0);
        option_row(ui, "startup", row, &mut self.startup, t("SetupStartup"));
        ui.label(rect(row.x, row.y + 22.0, row.w - 56.0, 20.0), t("SetupStartupHint"), SMALL, c.text_secondary);
        area.cut_top(12.0);

        if self.declined {
            status_line(ui, area, icons::INFO, t("ShellAdminDeclined"), c.warn_text);
        } else {
            status_line(ui, area, icons::ADMIN, t("SetupNeedsApproval"), c.text_muted);
        }

        let ready = self.is_ready();
        let row = [
            RowButton::new("without", t("SetupWithout")),
            RowButton::new("install", t("SetupInstall")).primary().icon(icons::ADMIN).enabled(ready),
        ];
        match ui.dialog_buttons(buttons, &row) {
            Some(0) => self.finish(Choice::RunWithoutInstalling),
            Some(_) => self.install(ui),
            None if response.submitted && ready => self.install(ui),
            None => {}
        }
        if self.first_frame {
            self.first_frame = false;
            ui.set_focus("install");
        }
    }
}

/// A switch whose text leaves room for a hint below it.
fn option_row(ui: &mut Ui<'_>, id: &str, row: Rect, on: &mut bool, text: &str) -> bool {
    let changed = ui.toggle(id, row, on, text);
    let color = ui.colors.text;
    ui.label(rect(row.x, row.y, row.w - 56.0, 22.0), text, BODY.weight(600), color);
    changed
}

pub(crate) fn no_thread() -> SetupError {
    let message = std::io::Error::last_os_error().to_string();
    SetupError::Failed { step: Step::Check, message, left_behind: Vec::new() }
}

/// Text over a progress bar in the middle of the window.
pub(crate) fn working(ui: &mut Ui<'_>, area: Rect, title: &str, text: &str, share: Option<f32>) {
    let c = ui.colors;
    let mut place = area.centered(area.w - 48.0, 132.0);
    let logo = place.cut_top(48.0).centered(48.0, 48.0);
    ui.logo(logo);
    place.cut_top(16.0);
    ui.label(place.cut_top(26.0), title, TextStyle::size(18.0).weight(600).center(), c.text);
    place.cut_top(4.0);
    ui.label(place.cut_top(20.0), text, BODY.center(), c.text_secondary);
    place.cut_top(12.0);
    ui.progress("progress", place.cut_top(6.0), share);
}

impl View for SetupView {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        self.follow_work();
        let (area, buttons) = frame(ui, t("SetupTitle"));
        match &self.page {
            Page::Options => self.options_page(ui, area, buttons),
            Page::Working(step) => {
                let text = step.map_or(t("UpdateApproving"), parts::step_text);
                let share = step.map(|s| f32::from(s.percent()) / 100.0);
                working(ui, area, t("SetupInstalling"), text, share);
            }
            Page::Done => {
                let folder = PathBuf::from(self.path.trim());
                let text = tf!("SetupDoneFmt", folder.display().to_string());
                success(ui, area, t("SetupDone"), &text);
                let row = [
                    RowButton::new("close", t("ShellClose")),
                    RowButton::new("start", t("SetupStart")).primary().icon(icons::PLAY),
                ];
                focus_first(ui, "start");
                match ui.dialog_buttons(buttons, &row) {
                    Some(0) => self.finish(Choice::Quit),
                    Some(_) => self.finish(Choice::Start(folder.join(PROGRAM_NAME))),
                    None => {}
                }
            }
            Page::Failed(error) => {
                parts::error_page(ui, area, t("SetupFailed"), error);
                let row = [
                    RowButton::new("close", t("ShellClose")),
                    RowButton::new("back", t("SetupBack")),
                    RowButton::new("retry", t("SetupRetry")).primary().icon(icons::REFRESH),
                ];
                focus_first(ui, "retry");
                match ui.dialog_buttons(buttons, &row) {
                    Some(0) => self.finish(Choice::Quit),
                    Some(1) => {
                        self.page = Page::Options;
                        self.first_frame = true;
                        self.changed(None);
                    }
                    Some(_) => self.install(ui),
                    None => {}
                }
            }
        }
        if !matches!(self.page, Page::Working(_)) && ui.take_key(|k| k.plain(VK_ESCAPE)) {
            self.finish(Choice::Quit);
        }
    }

    fn close(&mut self, _: &Window) -> bool {
        // The elevated process would go on without anybody seeing the result.
        if !matches!(self.page, Page::Working(_)) {
            self.finish(Choice::Quit);
        }
        false
    }

    fn destroyed(&mut self) {
        self.finish(Choice::Quit);
    }
}

/// Puts the keyboard on the main button of a page that just appeared.
pub(crate) fn focus_first(ui: &mut Ui<'_>, main: &str) {
    if ui.focus().is_none() {
        ui.set_focus(main);
    }
}
