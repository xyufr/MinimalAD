//! The update button in the title bar and its dialog.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};

use minimalad_core::i18n::t;
use minimalad_core::tf;
use minimalad_toolkit::widgets::{BODY, RowButton, SMALL, TITLE};
use minimalad_toolkit::{ButtonKind, Color, Rect, Size, TextStyle, Ui, UiHandle, Waker, defer, icons, rect};
use minimalad_update::{AppRelease, Signature, UpdateError, Updater, Version};

use crate::backend::{Package, RealUpdates, UpdateBackend, UpdateTarget};
use crate::parts::size_text;

/// What the update needs from the application. All are called from the message loop and never from inside `ui`, so
/// they may open windows and borrow views.
#[derive(Clone)]
pub struct UpdateHost {
    /// An automatic check found this version for the first time.
    pub new_version: Rc<dyn Fn(Version)>,
    /// Whether work is running that must not be cut off, such as a recording or a clean-up.
    pub is_busy: Rc<dyn Fn() -> bool>,
    /// The installer runs and waits for this process to end. It starts the new version itself.
    pub exit: Rc<dyn Fn()>,
    /// The program file was replaced. Release the single-instance mutex, start the same path again, and exit.
    pub restart: Rc<dyn Fn()>,
}

/// Longer notes are cut. Nobody reads more in a dialog, and the text is laid out as a whole.
const MAX_NOTES: usize = 12_000;

enum Phase {
    Idle,
    Checking,
    Latest,
    Available(AppRelease),
    Downloading {
        release: AppRelease,
        percent: u8,
        cancel: Arc<AtomicBool>,
    },
    /// Downloaded and verified.
    Ready {
        release: AppRelease,
        package: Box<dyn Package>,
    },
    /// The administrator prompt is open, or the file is being replaced.
    Applying {
        release: AppRelease,
        signature: Signature,
    },
    /// The program file is the new version already.
    Replaced(AppRelease),
    /// The installer waits for this process.
    Leaving,
}

enum Note {
    Problem(UpdateError),
    /// Something is running that must not be cut off.
    Busy,
}

enum News {
    Found(Result<Option<AppRelease>, UpdateError>),
    Quiet(Option<Version>),
    Percent(u8),
    Downloaded(Result<Box<dyn Package>, UpdateError>),
    Applied(Box<dyn Package>, Result<(), UpdateError>),
}

struct State {
    phase: Phase,
    note: Option<Note>,
    is_open: bool,
    notes: Rc<str>,
}

struct Inner {
    backend: Arc<dyn UpdateBackend>,
    host: UpdateHost,
    state: RefCell<State>,
    news: Receiver<News>,
    sender: Sender<News>,
    ui: UiHandle,
    waker: RefCell<Option<Waker>>,
    quiet: Cell<bool>,
    /// The page that the dialog showed last.
    shown: Cell<Option<std::mem::Discriminant<Phase>>>,
}

thread_local! {
    /// Lets worker threads reach the state although it belongs to this thread.
    static ALL: RefCell<Vec<Weak<Inner>>> = const { RefCell::new(Vec::new()) };
}

/// The update feature of the main window. Clones are handles to the same state.
#[derive(Clone)]
pub struct Updates(Rc<Inner>);

impl Updates {
    pub fn new(updater: Arc<Updater>, target: UpdateTarget, host: UpdateHost) -> Self {
        Self::with(Arc::new(RealUpdates::new(updater, target)), host)
    }

    /// For tests and pictures: with another network and installer.
    pub fn with(backend: Arc<dyn UpdateBackend>, host: UpdateHost) -> Self {
        let (sender, news) = channel();
        let state = State { phase: Phase::Idle, note: None, is_open: false, notes: "".into() };
        let inner = Rc::new(Inner {
            backend,
            host,
            state: RefCell::new(state),
            news,
            sender,
            ui: UiHandle::current(),
            waker: RefCell::default(),
            quiet: Cell::new(false),
            shown: Cell::new(None),
        });
        ALL.with_borrow_mut(|all| {
            all.retain(|w| w.strong_count() > 0);
            all.push(Rc::downgrade(&inner));
        });
        Self(inner)
    }

    /// For the timer: 15 seconds after the start, then daily (`FIRST_CHECK_DELAY` and `CHECK_INTERVAL`). Call it also
    /// when automatic checks are turned off, because it removes what the previous update left.
    pub fn check_in_background(&self, automatic: bool) {
        let resting = matches!(self.0.state.borrow().phase, Phase::Idle | Phase::Latest | Phase::Available(_));
        if resting && !self.0.quiet.replace(true) {
            let backend = self.0.backend.clone();
            let started = self.0.work(move |send| send(News::Quiet(backend.check_quietly(automatic))));
            self.0.quiet.set(started);
        }
    }

    /// Looks for a new version now, as the button does.
    pub fn check(&self) {
        self.0.check();
    }

    /// Shows the dialog when there is something to show, for a click on the notification.
    pub fn show(&self) {
        let mut state = self.0.state.borrow_mut();
        state.is_open = !matches!(state.phase, Phase::Idle | Phase::Checking | Phase::Latest);
        drop(state);
        self.0.redraw();
    }

    /// A download that closing the program would lose.
    pub fn is_working(&self) -> bool {
        matches!(self.0.state.borrow().phase, Phase::Downloading { .. } | Phase::Applying { .. })
    }

    /// Cuts its room from the right end of `bar`.
    pub fn title_button(&self, ui: &mut Ui<'_>, bar: &mut Rect, compact: bool) {
        self.0.attach(ui);
        let (icon, text, kind, active) = {
            let state = self.0.state.borrow();
            match &state.phase {
                Phase::Idle => (icons::DOWNLOAD, t("UpdateCheck").to_owned(), ButtonKind::Subtle, true),
                Phase::Checking => ("", t("UpdateChecking").to_owned(), ButtonKind::Subtle, false),
                Phase::Latest => (icons::COMPLETED, t("UpdateLatest").to_owned(), ButtonKind::Subtle, true),
                Phase::Downloading { percent, .. } => {
                    (icons::DOWNLOAD, tf!("UpdateDownloadingFmt", i32::from(*percent)), ButtonKind::Secondary, true)
                }
                Phase::Applying { .. } | Phase::Leaving => {
                    let text = match state.phase {
                        Phase::Leaving => "SetupUpdateLeaving",
                        _ if self.0.backend.is_installed() => "UpdateApproving",
                        _ => "SetupUpdateReplacing",
                    };
                    ("", t(text).to_owned(), ButtonKind::Subtle, true)
                }
                Phase::Available(release) | Phase::Ready { release, .. } | Phase::Replaced(release) => {
                    let text = tf!("UpdateInstallFmt", release.version.to_string());
                    (icons::DOWNLOAD, text, ButtonKind::Primary, true)
                }
            }
        };
        let spins = icon.is_empty();
        let width = if compact { 32.0 } else { ui.button_width(&text, Some(icon)) };
        let place = bar.cut_right(width);
        let place = place.centered(place.w, 30.0);
        bar.cut_right(8.0);
        let clicked = ui.enabled(active, |ui| match (compact, spins) {
            (true, false) => ui.icon_button("title-update", place, icon, &text, kind).clicked,
            (true, true) => ui.icon_button("title-update", place, " ", &text, kind).clicked,
            // The spinner is drawn over the empty place of the icon.
            (false, _) => ui.button("title-update", place, Some(if spins { " " } else { icon }), &text, kind).clicked,
        });
        if spins {
            let x = if compact { place.x + 8.0 } else { place.x + 11.0 };
            ui.spinner(rect(x, place.y + 7.0, 16.0, 16.0));
        }
        if clicked {
            if matches!(self.0.state.borrow().phase, Phase::Idle | Phase::Latest) {
                self.0.check();
            } else {
                self.0.state.borrow_mut().is_open = true;
                ui.repaint_after(std::time::Duration::ZERO);
            }
        }
    }

    /// The dialog, when it is open. Call it last in the `ui` of the main window.
    pub fn dialog(&self, ui: &mut Ui<'_>) {
        self.0.attach(ui);
        let mut action = None;
        {
            let state = self.0.state.borrow();
            if !state.is_open {
                self.0.shown.set(None);
                return;
            }
            let height =
                if matches!(state.phase, Phase::Idle | Phase::Replaced(_) | Phase::Leaving) { 230.0 } else { 540.0 };
            let escape = ui.modal("update-dialog", Size { w: 600.0, h: height }, |ui, area| {
                action = self.0.content(ui, area, &state);
            });
            // Nothing is lost by closing: a download goes on, and the title bar shows its progress.
            if escape && !matches!(state.phase, Phase::Applying { .. } | Phase::Leaving) {
                action = Some(Action::Hide);
            }
        }
        if let Some(action) = action {
            self.0.act(action);
            ui.repaint_after(std::time::Duration::ZERO);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Hide,
    Check,
    Download,
    Cancel,
    Install,
    Restart,
}

impl Inner {
    fn attach(&self, ui: &Ui<'_>) {
        let mut waker = self.waker.borrow_mut();
        if waker.is_none() {
            *waker = Some(ui.waker().clone());
        }
    }

    fn redraw(&self) {
        if let Some(waker) = &*self.waker.borrow() {
            waker.wake();
        }
    }

    /// Runs `work` on its own thread. What it sends arrives in [`Inner::receive`], also while the window is hidden.
    fn work(&self, work: impl FnOnce(&dyn Fn(News)) + Send + 'static) -> bool {
        let (sender, ui) = (self.sender.clone(), self.ui.clone());
        let send = move |news| {
            let _ = sender.send(news);
            ui.post(|| {
                let all = ALL.with_borrow(|all| all.iter().filter_map(Weak::upgrade).collect::<Vec<_>>());
                all.iter().for_each(|inner| inner.receive());
            });
        };
        let work = move || {
            let _running = minimalad_toolkit::executor::Running::new();
            work(&send);
        };
        std::thread::Builder::new().name("update".into()).spawn(work).is_ok()
    }

    fn receive(&self) {
        while let Ok(news) = self.news.try_recv() {
            self.handle(news);
        }
        self.redraw();
    }

    fn set_available(state: &mut State, release: AppRelease) {
        let notes = release.notes.replace("\r\n", "\n");
        let notes = notes.trim();
        state.notes = match notes.char_indices().nth(MAX_NOTES) {
            Some((end, _)) => format!("{}…", &notes[..end]).into(),
            None => notes.into(),
        };
        state.phase = Phase::Available(release);
    }

    fn handle(&self, news: News) {
        let mut state = self.state.borrow_mut();
        let state = &mut *state;
        match news {
            News::Quiet(found) => {
                self.quiet.set(false);
                let resting = matches!(state.phase, Phase::Idle | Phase::Latest | Phase::Available(_));
                if let (Some(version), Some(release), true) = (found, self.backend.known(), resting) {
                    Self::set_available(state, release);
                    let tell = self.host.new_version.clone();
                    defer(move || tell(version));
                }
            }
            News::Found(result) => {
                if !matches!(state.phase, Phase::Checking) {
                    return;
                }
                state.phase = Phase::Latest;
                match result {
                    Ok(Some(release)) => {
                        Self::set_available(state, release);
                        state.is_open = true;
                    }
                    Ok(None) => {}
                    Err(error) => {
                        state.phase = Phase::Idle;
                        state.note = Some(Note::Problem(error));
                        state.is_open = true;
                    }
                }
            }
            News::Percent(value) => {
                if let Phase::Downloading { percent, .. } = &mut state.phase {
                    *percent = value;
                }
            }
            News::Downloaded(result) => {
                let Phase::Downloading { release, .. } = &state.phase else { return };
                let release = release.clone();
                match result {
                    Ok(package) => {
                        state.phase = Phase::Ready { release, package };
                        state.is_open = true;
                    }
                    Err(error) => {
                        state.phase = Phase::Available(release);
                        if !error.is_silent() {
                            state.note = Some(Note::Problem(error));
                            state.is_open = true;
                        }
                    }
                }
            }
            News::Applied(package, result) => {
                let Phase::Applying { release, .. } = &state.phase else { return };
                let release = release.clone();
                match result {
                    Ok(()) if self.backend.is_installed() => {
                        // The file has to stay locked until this process has ended, whatever is dropped before.
                        std::mem::forget(package);
                        state.phase = Phase::Leaving;
                        let exit = self.host.exit.clone();
                        defer(move || exit());
                    }
                    Ok(()) => state.phase = Phase::Replaced(release),
                    Err(error) => {
                        if !error.is_silent() {
                            state.note = Some(Note::Problem(error));
                        }
                        state.phase = Phase::Ready { release, package };
                    }
                }
                state.is_open = true;
            }
        }
    }

    fn check(&self) {
        {
            let mut state = self.state.borrow_mut();
            if !matches!(state.phase, Phase::Idle | Phase::Latest) {
                return;
            }
            state.phase = Phase::Checking;
            state.note = None;
            state.is_open = false;
        }
        let backend = self.backend.clone();
        if !self.work(move |send| send(News::Found(backend.find()))) {
            self.handle(News::Found(Err(std::io::Error::last_os_error().into())));
        }
        self.redraw();
    }

    fn download(&self) {
        let mut state = self.state.borrow_mut();
        let Phase::Available(release) = &state.phase else { return };
        let (release, cancel) = (release.clone(), Arc::new(AtomicBool::new(false)));
        state.note = None;
        let (backend, wanted, stop) = (self.backend.clone(), release.clone(), cancel.clone());
        state.phase = Phase::Downloading { release, percent: 0, cancel };
        drop(state);
        let started = self.work(move |send| {
            let result = backend.download(&wanted, &mut |percent| send(News::Percent(percent)), &stop);
            send(News::Downloaded(result));
        });
        if !started {
            self.handle(News::Downloaded(Err(std::io::Error::last_os_error().into())));
        }
    }

    /// Not called from inside `ui`, because the application may have to borrow its views to answer.
    fn apply(&self) {
        let busy = (self.host.is_busy)();
        let mut state = self.state.borrow_mut();
        if !matches!(state.phase, Phase::Ready { .. }) {
            return;
        }
        if busy {
            state.note = Some(Note::Busy);
            return;
        }
        state.note = None;
        let Phase::Ready { release, package } = std::mem::replace(&mut state.phase, Phase::Idle) else { return };
        state.phase = Phase::Applying { release: release.clone(), signature: package.signature().clone() };
        drop(state);
        // Through a slot, so that the package survives when no thread can be started.
        let slot = Arc::new(std::sync::Mutex::new(Some(package)));
        let take = |slot: &std::sync::Mutex<Option<_>>| slot.lock().unwrap_or_else(|e| e.into_inner()).take();
        let shared = slot.clone();
        let started = self.work(move |send| {
            if let Some(package) = take(&shared) {
                let result = package.apply();
                send(News::Applied(package, result));
            }
        });
        if !started && let Some(package) = take(&slot) {
            self.handle(News::Applied(package, Err(std::io::Error::last_os_error().into())));
        }
    }

    /// Runs `action` on this state after the current event.
    fn later(&self, action: fn(&Inner)) {
        let me = ALL.with_borrow(|all| all.iter().find(|w| std::ptr::eq(w.as_ptr(), self)).cloned());
        defer(move || {
            if let Some(me) = me.and_then(|me| me.upgrade()) {
                action(&me);
                me.redraw();
            }
        });
    }

    fn act(&self, action: Action) {
        match action {
            Action::Hide => {
                let mut state = self.state.borrow_mut();
                state.is_open = false;
                state.note = None;
            }
            Action::Check => self.check(),
            Action::Download => self.download(),
            Action::Cancel => {
                if let Phase::Downloading { cancel, .. } = &self.state.borrow().phase {
                    cancel.store(true, Ordering::Relaxed);
                }
            }
            Action::Install => self.later(Inner::apply),
            Action::Restart => self.later(|me| {
                if (me.host.is_busy)() {
                    me.state.borrow_mut().note = Some(Note::Busy);
                } else {
                    (me.host.restart)();
                }
            }),
        }
    }

    // --- Dialog -----------------------------------------------------------------------------------------------

    fn content(&self, ui: &mut Ui<'_>, area: Rect, state: &State) -> Option<Action> {
        let mut area = area;
        let buttons = area.cut_bottom(32.0);
        area.cut_bottom(20.0);
        let (action, main) = match &state.phase {
            Phase::Idle | Phase::Checking | Phase::Latest => {
                title(ui, &mut area, icons::WARNING, t("SetupUpdateCheckFailed"), "");
                area.cut_top(14.0);
                show_note(ui, area, state.note.as_ref());
                let row = [
                    RowButton::new("update-close", t("ShellClose")),
                    RowButton::new("update-main", t("SetupRetry")).primary().icon(icons::REFRESH),
                ];
                (pick(ui, buttons, &row, &[Action::Hide, Action::Check]), "update-main")
            }
            Phase::Replaced(release) => {
                let text = t("SetupUpdateReplaced");
                title(ui, &mut area, icons::COMPLETED, &version_title(release), text);
                area.cut_top(14.0);
                show_note(ui, area, state.note.as_ref());
                let row = [
                    RowButton::new("update-close", t("SetupUpdateLater")),
                    RowButton::new("update-main", t("SetupUpdateRestart")).primary().icon(icons::REFRESH),
                ];
                (pick(ui, buttons, &row, &[Action::Hide, Action::Restart]), "update-main")
            }
            Phase::Leaving => {
                title(ui, &mut area, icons::COMPLETED, t("SetupUpdateLeaving"), t("SetupUpdateLeavingText"));
                (None, "")
            }
            Phase::Available(release) => {
                self.details(ui, area, state, release, None, None);
                let retry = matches!(state.note, Some(Note::Problem(_)));
                let text = if retry { t("SetupRetry") } else { t("SetupUpdateDownload") };
                let icon = if retry { icons::REFRESH } else { icons::DOWNLOAD };
                let row = [
                    RowButton::new("update-close", t("SetupUpdateLater")),
                    RowButton::new("update-main", text).primary().icon(icon),
                ];
                (pick(ui, buttons, &row, &[Action::Hide, Action::Download]), "update-main")
            }
            Phase::Downloading { release, percent, cancel } => {
                self.details(ui, area, state, release, None, Some(*percent));
                let row = [
                    RowButton::new("update-cancel", t("SetupUpdateCancel")).enabled(!cancel.load(Ordering::Relaxed)),
                    RowButton::new("update-hide", t("SetupUpdateHide")),
                ];
                (pick(ui, buttons, &row, &[Action::Cancel, Action::Hide]), "update-hide")
            }
            Phase::Ready { release, package } => {
                self.details(ui, area, state, release, Some(package.signature()), None);
                let (text, icon) = self.install_button();
                let row = [
                    RowButton::new("update-close", t("SetupUpdateLater")),
                    RowButton::new("update-main", text).primary().icon(icon),
                ];
                (pick(ui, buttons, &row, &[Action::Hide, Action::Install]), "update-main")
            }
            Phase::Applying { release, signature } => {
                self.details(ui, area, state, release, Some(signature), None);
                let text = t(if self.backend.is_installed() { "UpdateApproving" } else { "SetupUpdateReplacing" });
                let mut place = buttons;
                let spinner = place.cut_left(20.0).centered(20.0, 20.0);
                ui.spinner(spinner);
                place.cut_left(10.0);
                let color = ui.colors.text_secondary;
                ui.label(place, text, BODY, color);
                (None, "")
            }
        };
        // The button that the keyboard was on may be gone now. The focus would only be found empty in the next frame,
        // and there may be none.
        let page = Some(std::mem::discriminant(&state.phase));
        if (self.shown.replace(page) != page || ui.focus().is_none()) && !main.is_empty() {
            ui.set_focus(main);
        }
        action
    }

    fn install_button(&self) -> (&'static str, &'static str) {
        if self.backend.is_installed() {
            (t("SetupUpdateInstall"), icons::ADMIN)
        } else {
            (t("SetupUpdateReplace"), icons::CHECK)
        }
    }

    fn details(
        &self,
        ui: &mut Ui<'_>,
        mut area: Rect,
        state: &State,
        release: &AppRelease,
        signature: Option<&Signature>,
        percent: Option<u8>,
    ) {
        let c = ui.colors;
        let how = t(if self.backend.is_installed() { "SetupUpdateHow" } else { "SetupUpdateHowFile" });
        title(ui, &mut area, icons::DOWNLOAD, &version_title(release), how);
        area.cut_top(14.0);

        // From the bottom, because the notes take what is left.
        if state.note.is_some() {
            let height = show_note_height(ui, area.w, state.note.as_ref());
            let place = area.cut_bottom(height);
            show_note(ui, place, state.note.as_ref());
            area.cut_bottom(12.0);
        }
        if let Some(percent) = percent {
            let mut place = area.cut_bottom(30.0);
            let bar = place.cut_bottom(6.0);
            ui.progress("update-progress", bar, Some(f32::from(percent) / 100.0));
            ui.label(place.cut_top(18.0), tf!("UpdateDownloadingFmt", i32::from(percent)), SMALL, c.text_secondary);
            area.cut_bottom(12.0);
        }

        let (signed, color) = match signature {
            None => (t("SetupUpdateUnchecked").to_owned(), c.text_secondary),
            Some(Signature::Valid { signer, .. }) => (tf!("SetupUpdateSignedFmt", signer), c.ok_text),
            Some(Signature::Unsigned) => (t("SetupUpdateUnsigned").to_owned(), c.warn_text),
            // Such a file is refused before it gets here.
            Some(Signature::Invalid(_)) => (t("SetupUpdateErrInvalid").to_owned(), c.danger_text),
        };
        let hash = match signature {
            None => (t("SetupUpdateUnchecked"), c.text_secondary),
            Some(_) => (t("SetupUpdateHashOk"), c.ok_text),
        };
        let size = size_text(release.size);
        let rows = [
            (t("SetupUpdateSize"), size.as_str(), c.text_secondary, None),
            (t("SetupUpdateHash"), hash.0, hash.1, Some(release.sha256.as_str())),
            (t("SetupUpdateSignature"), signed.as_str(), color, None),
        ];
        let names = rows.iter().map(|r| ui.measure(r.0, &SMALL.weight(600), 0.0).w).fold(0.0, f32::max) + 18.0;
        let heights = rows.map(|r| ui.measure(r.1, &SMALL.wrapped(), area.w - names).h.max(17.0) + 5.0);
        let mut facts = area.cut_bottom(heights.iter().sum());
        for ((name, value, color, tip), height) in rows.into_iter().zip(heights) {
            let mut line = facts.cut_top(height);
            ui.label(rect(line.x, line.y, names, 17.0), name, SMALL.weight(600), c.text);
            if let Some(tip) = tip {
                ui.tooltip("update-hash", line, tip);
            }
            line.cut_left(names);
            ui.paragraph(line, value, SMALL, color);
        }
        area.cut_bottom(10.0);

        ui.label(area.cut_top(20.0), t("SetupUpdateNotes"), TITLE, c.text);
        area.cut_top(6.0);
        ui.scene.rounded(area, 8.0, c.background, Some((1.0, c.card_border)));
        let notes = area.inset(12.0);
        let text = if state.notes.is_empty() { t("SetupUpdateNoNotes") } else { &*state.notes };
        ui.scroll("update-notes", notes, |ui, place| ui.paragraph(place, text, BODY, c.text_secondary));
    }
}

fn version_title(release: &AppRelease) -> String {
    tf!("SetupUpdateTitleFmt", release.version.to_string())
}

/// Icon, title and a text. Cuts its room from `area`.
fn title(ui: &mut Ui<'_>, area: &mut Rect, icon: &'static str, title: &str, text: &str) {
    let c = ui.colors;
    let width = area.w - 52.0;
    let height = ui.measure(text, &BODY.wrapped(), width).h;
    let mut place = area.cut_top(if text.is_empty() { 36.0 } else { 26.0 + height });
    let circle = place.cut_left(52.0);
    let circle = rect(circle.x, circle.y, 36.0, 36.0);
    ui.scene.ellipse(circle, c.selected, None);
    ui.icon(circle, icon, 17.0, c.selected_text);
    let line = place.cut_top(if text.is_empty() { 36.0 } else { 24.0 });
    ui.label(line, title, TextStyle::size(17.0).weight(600), c.text);
    place.cut_top(2.0);
    ui.paragraph(place, text, BODY, c.text_secondary);
}

fn pick(ui: &mut Ui<'_>, area: Rect, row: &[RowButton<'_>], actions: &[Action]) -> Option<Action> {
    ui.dialog_buttons(area, row).and_then(|i| actions.get(i).copied())
}

fn note_text(note: &Note) -> String {
    let error = match note {
        Note::Busy => return t("SetupUpdateBusy").into(),
        Note::Problem(error) => error,
    };
    match error {
        UpdateError::Network(detail) => format!("{}\n{detail}", t("SetupUpdateErrNetwork")),
        UpdateError::Invalid(detail) => format!("{}\n{detail}", t("SetupUpdateErrInvalid")),
        UpdateError::Launch(detail) => tf!("UpdateFailedFmt", detail),
        UpdateError::Io(error) => tf!("UpdateFailedFmt", error.to_string()),
        UpdateError::Busy => t("SetupUpdateErrBusy").into(),
        UpdateError::Cancelled | UpdateError::Declined => t("ShellAdminDeclined").into(),
    }
}

fn show_note_height(ui: &Ui<'_>, width: f32, note: Option<&Note>) -> f32 {
    note.map_or(0.0, |note| ui.measure(&note_text(note), &BODY.wrapped(), width - 48.0).h.max(18.0) + 20.0)
}

fn show_note(ui: &mut Ui<'_>, area: Rect, note: Option<&Note>) {
    if let Some(note) = note {
        let c = ui.colors;
        let (fill, color): (Color, Color) = match note {
            Note::Busy => (c.warn, c.warn_text),
            Note::Problem(_) => (c.danger.fade(0.15), c.danger_text),
        };
        ui.notice(area, icons::WARNING, &note_text(note), fill, color);
    }
}
