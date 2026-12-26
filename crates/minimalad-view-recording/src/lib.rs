//! Screen recording as the user sees it: choosing the area, the bar and the frame during the recording, and the page
//! of the main window. The recording itself is done by `minimalad-recording`.
//!
//! The application makes one [`RecordingUi`] and hands it to the tray, the hotkey and the [`RecordingPage`].

mod area;
mod bar;
mod border;
mod layers;
mod library;
mod page;
mod stage;
mod texts;
mod timer;

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use minimalad_core::i18n::t;
use minimalad_core::tf;
use minimalad_recording::{
    CancelMode, FrameRate, MouseEffect, Outcome, PixelRect, Recorder, RecordingOptions, RecordingResult, Stats,
    settings,
};
use minimalad_toolkit::window::{Kind, Place, WindowOptions};
use minimalad_toolkit::{Window, defer, theme};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Input::KeyboardAndMouse::{MOD_NOREPEAT, RegisterHotKey, UnregisterHotKey, VK_ESCAPE};
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId, SetForegroundWindow};

use bar::Bar;
use border::Border;
pub use page::{PageHost, RecordingPage};
#[doc(hidden)]
pub use stage::StageOptions;
use stage::{Stage, StageEvent};

const ESCAPE_HOTKEY: i32 = 0x4D43;

/// What the recording tells the application. All run on the UI thread, outside of any view.
pub struct RecordingHooks {
    /// [`RecordingUi::phase`] has changed: update the tray icon and buttons.
    pub changed: Box<dyn Fn()>,
    /// A translated message for a notification, and whether it is about an error.
    pub notify: Box<dyn Fn(&str, bool)>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Phase {
    #[default]
    Idle,
    /// Waiting for a menu or window to disappear, then choosing the area.
    Choosing,
    /// The area can be adjusted. Nothing is recorded yet.
    Ready,
    /// Also while it starts and while it is paused.
    Recording,
    Saving,
    Canceling,
}

type Done = Box<dyn FnOnce(Option<PathBuf>)>;

/// The one recording an application can make at a time, with all its windows.
pub struct RecordingUi {
    this: Weak<Self>,
    hooks: RecordingHooks,
    options: StageOptions,
    pub(crate) phase: Cell<Phase>,
    /// Counts the attempts, so that a late timer does not touch the next one.
    attempt: Cell<u32>,
    done: RefCell<Option<Done>>,
    stage: RefCell<Option<Rc<Stage>>>,
    bar: RefCell<Option<Window>>,
    border: RefCell<Option<Border>>,
    pub(crate) recorder: RefCell<Option<Recorder>>,
    area: Cell<PixelRect>,
    /// The program the user worked with before the overlay.
    previous: Cell<HWND>,
    has_escape: Cell<bool>,
    statistics: RefCell<Option<(Instant, Stats)>>,
    frame_rate: Cell<FrameRate>,
    sound: Cell<bool>,
    mouse_effect: Cell<MouseEffect>,
}

impl RecordingUi {
    pub fn new(hooks: RecordingHooks) -> Rc<Self> {
        Self::with_options(hooks, StageOptions::default())
    }

    #[doc(hidden)]
    pub fn with_options(hooks: RecordingHooks, options: StageOptions) -> Rc<Self> {
        Rc::new_cyclic(|this| Self {
            this: this.clone(),
            hooks,
            options,
            phase: Cell::default(),
            attempt: Cell::new(0),
            done: RefCell::default(),
            stage: RefCell::default(),
            bar: RefCell::default(),
            border: RefCell::default(),
            recorder: RefCell::default(),
            area: Cell::default(),
            previous: Cell::default(),
            has_escape: Cell::new(false),
            statistics: RefCell::default(),
            frame_rate: Cell::new(settings::load_frame_rate()),
            sound: Cell::new(settings::load_sound()),
            mouse_effect: Cell::new(settings::load_mouse_effect()),
        })
    }

    /// Takes the next step: choose the area, start, or stop.
    ///
    /// Returns true when this call began to choose an area. Only then `done` is kept, and called once at the end with
    /// the finished video, or `None` when there is none. `delay` gives a closing menu or window time to disappear.
    /// Do not call it from inside of a view; use [`minimalad_toolkit::defer`] there.
    pub fn toggle(&self, delay: Duration, done: impl FnOnce(Option<PathBuf>) + 'static) -> bool {
        match self.phase.get() {
            Phase::Idle => {
                *self.done.borrow_mut() = Some(Box::new(done));
                self.set_phase(Phase::Choosing);
                self.attempt.set(self.attempt.get().wrapping_add(1));
                let attempt = self.attempt.get();
                let this = self.this.clone();
                timer::after(delay, move || {
                    if let Some(this) = this.upgrade()
                        && this.attempt.get() == attempt
                        && this.phase.get() == Phase::Choosing
                        && this.stage.borrow().is_none()
                    {
                        this.choose_area();
                    }
                });
                return true;
            }
            Phase::Choosing => {
                if let Some(stage) = &*self.stage.borrow() {
                    stage.activate();
                }
            }
            Phase::Ready => self.start(),
            Phase::Recording => self.stop(),
            Phase::Saving | Phase::Canceling => {}
        }
        false
    }

    pub fn phase(&self) -> Phase {
        self.phase.get()
    }

    /// Between the start and the stop.
    pub fn is_recording(&self) -> bool {
        self.phase.get() == Phase::Recording
    }

    /// From choosing the area until the file is complete.
    pub fn is_active(&self) -> bool {
        self.phase.get() != Phase::Idle
    }

    /// Length of the video until now; `None` while nothing is recorded.
    pub fn elapsed(&self) -> Option<Duration> {
        self.recorder.borrow().as_ref().map(Recorder::elapsed)
    }

    pub fn is_paused(&self) -> bool {
        self.recorder.borrow().as_ref().is_some_and(Recorder::is_paused)
    }

    pub fn frame_rate(&self) -> FrameRate {
        self.frame_rate.get()
    }

    /// Counts for the next recording.
    pub fn set_frame_rate(&self, rate: FrameRate) {
        self.frame_rate.set(rate);
        settings::save_frame_rate(rate);
    }

    pub fn sound(&self) -> bool {
        self.sound.get()
    }

    /// Also changes the running recording.
    pub fn set_sound(&self, on: bool) {
        self.sound.set(on);
        settings::save_sound(on);
        if let Some(recorder) = &*self.recorder.borrow() {
            recorder.set_muted(!on);
        }
    }

    pub fn mouse_effect(&self) -> MouseEffect {
        self.mouse_effect.get()
    }

    /// Also changes the running recording.
    pub fn set_mouse_effect(&self, effect: MouseEffect) {
        self.mouse_effect.set(effect);
        settings::save_mouse_effect(effect);
        if let Some(recorder) = &*self.recorder.borrow() {
            recorder.set_mouse_effect(effect);
        }
    }

    /// Colors or texts have changed.
    pub fn restyle(&self) {
        let failed = self.stage.borrow().as_ref().is_some_and(|s| s.restyle().is_err());
        if failed {
            return self.cancel();
        }
        if let Some(border) = &*self.border.borrow() {
            border.recolor(theme::palette().danger);
        }
        if let Some(bar) = &*self.bar.borrow() {
            bar.restyle();
        }
        self.place_bar();
    }

    /// Ends whatever is going on and waits until the video is complete, because the application exits or Windows signs
    /// out. Without its end the file could not be played. `done` is not called. False if the video is not complete.
    pub fn finish(&self) -> bool {
        self.attempt.set(self.attempt.get().wrapping_add(1));
        self.done.borrow_mut().take();
        let recorder = self.recorder.borrow_mut().take();
        self.close_windows();
        let result = recorder.map(|recorder| {
            recorder.stop();
            recorder.wait(Duration::from_secs(15))
        });
        if self.is_active() {
            self.set_phase(Phase::Idle);
        }
        !matches!(result, Some(None | Some(Err(_))))
    }

    fn set_phase(&self, phase: Phase) {
        self.phase.set(phase);
        (self.hooks.changed)();
    }

    fn choose_area(&self) {
        // SAFETY: plain call.
        self.previous.set(unsafe { GetForegroundWindow() });
        let this = self.this.clone();
        let stage = Stage::open(self.options.clone(), move |event| {
            if let Some(this) = this.upgrade() {
                this.stage_event(event);
            }
        });
        match stage {
            Ok(stage) => *self.stage.borrow_mut() = Some(stage),
            Err(error) => {
                (self.hooks.notify)(&tf!("RecordFailedFmt", error.message()), true);
                self.end(None);
            }
        }
    }

    fn stage_event(&self, event: StageEvent) {
        match event {
            StageEvent::Chosen(area) if self.phase.get() == Phase::Choosing => {
                self.area.set(area);
                let stage = self.stage.borrow().clone();
                if stage.is_none_or(|s| s.edit(area).is_err()) || !self.open_bar() {
                    return self.cancel();
                }
                self.set_phase(Phase::Ready);
            }
            StageEvent::Changed(area) => self.area.set(area),
            StageEvent::Settled(area) => {
                self.area.set(area);
                self.place_bar();
            }
            StageEvent::Start if self.phase.get() == Phase::Ready => self.start(),
            StageEvent::Cancel => self.cancel(),
            StageEvent::ToBar => {
                if let Some(bar) = &*self.bar.borrow() {
                    // SAFETY: plain call for an own window.
                    let _ = unsafe { SetForegroundWindow(bar.hwnd()) };
                }
            }
            StageEvent::Raised => {
                if let Some(bar) = &*self.bar.borrow() {
                    bar.set_topmost(true);
                }
            }
            StageEvent::Chosen(_) | StageEvent::Start => {}
        }
    }

    fn open_bar(&self) -> bool {
        let Some(monitor) = self.stage.borrow().as_ref().map(|s| s.monitor_of(&self.area.get())) else { return false };
        let (x, y) = bar::place(&self.area.get(), &monitor);
        let options = WindowOptions {
            title: t("RecordTitle").into(),
            kind: Kind::Overlay,
            size: bar::size(),
            place: Place::At(x, y),
            topmost: true,
            software: true,
            no_activate: true,
            hidden_from_capture: !self.options.capturable,
            ..Default::default()
        };
        let view = Rc::new(RefCell::new(Bar { owner: self.this.clone() }));
        match Window::open(options, view) {
            Ok(window) => {
                *self.bar.borrow_mut() = Some(window);
                true
            }
            Err(_) => false,
        }
    }

    /// Next to the area, which has moved, or with another size for another language.
    fn place_bar(&self) {
        let (bar, stage) = (self.bar.borrow(), self.stage.borrow());
        let Some(bar) = &*bar else { return };
        // During the recording it stays where the user put it.
        if let Some(stage) = &*stage {
            let monitor = stage.monitor_of(&self.area.get());
            let (x, y) = bar::place(&self.area.get(), &monitor);
            bar.move_to(x, y);
        }
        // Read after the move, because the monitor decides about the scale.
        let (r, size, scale) = (bar.bounds(), bar::size(), bar.scale());
        let (w, h) = ((size.w * scale).round() as i32, (size.h * scale).round() as i32);
        if (r.right - r.left, r.bottom - r.top) != (w, h) {
            bar.set_bounds(windows::Win32::Foundation::RECT { right: r.left + w, bottom: r.top + h, ..r });
        }
        bar.refresh();
    }

    pub(crate) fn start(&self) {
        if self.phase.get() != Phase::Ready {
            return;
        }
        let area = self.area.get();
        let (Some(waker), bar) = (self.bar.borrow().as_ref().map(Window::waker), self.bar_handle()) else { return };
        let mut options = RecordingOptions::new(area, settings::new_path(&settings::current_folder()));
        options.frame_rate = self.frame_rate();
        options.sound = self.sound();
        options.mouse_effect = self.mouse_effect();
        options.ignored_window = bar.0 as isize;
        options.on_finished = Some(Box::new(move || waker.wake()));
        let scale = options.scale;

        self.leave_overlay();
        match Recorder::start(options) {
            Ok(recorder) => {
                *self.recorder.borrow_mut() = Some(recorder);
                // The recording works without the line, too.
                let color = theme::palette().danger;
                *self.border.borrow_mut() = Border::show(&area, scale, color, self.options.capturable).ok();
                self.set_phase(Phase::Recording);
                if let Some(bar) = &*self.bar.borrow() {
                    bar.set_topmost(true);
                    bar.refresh();
                }
            }
            Err(error) => {
                (self.hooks.notify)(&error.user_text(), true);
                self.end(None);
            }
        }
    }

    /// Closes the overlay and gives the keyboard back to the program that is recorded.
    fn leave_overlay(&self) {
        // SAFETY: plain calls; a window that is gone makes them fail.
        unsafe {
            let front = GetForegroundWindow();
            let stage = self.stage.borrow().as_ref().map(|s| s.hwnd());
            let is_own = !front.is_invalid() && (Some(front) == stage || front == self.bar_handle());
            if is_own && !self.previous.get().is_invalid() {
                let _ = SetForegroundWindow(self.previous.get());
            }
        }
        let stage = self.stage.borrow_mut().take();
        if let Some(stage) = stage {
            stage.close();
        }
    }

    fn bar_handle(&self) -> HWND {
        self.bar.borrow().as_ref().map(Window::hwnd).unwrap_or_default()
    }

    pub(crate) fn toggle_pause(&self) {
        if let Some(recorder) = &*self.recorder.borrow() {
            if recorder.is_paused() {
                recorder.resume();
            } else {
                recorder.pause();
            }
        }
        self.refresh_bar();
    }

    pub(crate) fn stop(&self) {
        if self.phase.get() == Phase::Recording {
            if let Some(recorder) = &*self.recorder.borrow() {
                recorder.stop();
            }
            self.wait_for_file(Phase::Saving);
        }
    }

    /// Before the start this only closes the windows. Afterwards the video goes to the recycle bin, because Esc is
    /// easily pressed by mistake.
    pub fn cancel(&self) {
        match self.phase.get() {
            Phase::Choosing | Phase::Ready => {
                self.leave_overlay();
                self.end(None);
            }
            Phase::Recording => {
                if let Some(recorder) = &*self.recorder.borrow() {
                    recorder.cancel(CancelMode::RecycleBin);
                }
                self.wait_for_file(Phase::Canceling);
            }
            Phase::Idle | Phase::Saving | Phase::Canceling => {}
        }
    }

    /// Writing the end of a long video can take a moment.
    fn wait_for_file(&self, phase: Phase) {
        self.border.borrow_mut().take();
        self.set_phase(phase);
        self.release_escape();
        self.refresh_bar();
    }

    fn refresh_bar(&self) {
        if let Some(bar) = &*self.bar.borrow() {
            bar.refresh();
        }
    }

    /// The recorder says that it is done, also when an error stopped it.
    pub(crate) fn collect_result(&self) {
        let result = self.recorder.borrow().as_ref().and_then(|r| r.wait(Duration::ZERO));
        if let Some(result) = result {
            self.recorder.borrow_mut().take();
            self.report(result);
        }
    }

    fn report(&self, result: RecordingResult) {
        let path = match result {
            Ok(Outcome::Saved(path)) => Some(path),
            Ok(Outcome::Canceled) => {
                (self.hooks.notify)(t("RecordCanceled"), false);
                None
            }
            Err(error) => {
                (self.hooks.notify)(&error.user_text(), true);
                error.partial_file
            }
        };
        self.end(path);
    }

    fn end(&self, path: Option<PathBuf>) {
        self.close_windows();
        let done = self.done.borrow_mut().take();
        self.set_phase(Phase::Idle);
        if let Some(done) = done {
            done(path);
        }
    }

    fn close_windows(&self) {
        self.release_escape();
        self.border.borrow_mut().take();
        self.statistics.borrow_mut().take();
        let stage = self.stage.borrow_mut().take();
        if let Some(stage) = stage {
            stage.close();
        }
        let bar = self.bar.borrow_mut().take();
        if let Some(bar) = bar {
            bar.close();
        }
    }

    /// New numbers once a second are easier to read, and asking for the file size costs a little.
    pub(crate) fn statistics(&self, recorder: &Recorder) -> Stats {
        let mut last = self.statistics.borrow_mut();
        match &*last {
            Some((when, stats)) if when.elapsed() < Duration::from_millis(900) => stats.clone(),
            _ => {
                let stats = recorder.stats();
                *last = Some((Instant::now(), stats.clone()));
                stats
            }
        }
    }

    /// The recorded program is the active one, so only a global hotkey receives Esc. In other windows of this program
    /// the key keeps its meaning, for example closing a screenshot taken during the recording.
    pub(crate) fn update_escape(&self, bar: HWND) {
        let is_wanted = matches!(self.phase.get(), Phase::Ready | Phase::Recording) && {
            // SAFETY: plain calls; the process id has a valid place.
            let (front, process) = unsafe {
                let front = GetForegroundWindow();
                let mut process = 0;
                GetWindowThreadProcessId(front, Some(&mut process));
                (front, process)
            };
            let stage = self.stage.borrow().as_ref().map(|s| s.hwnd());
            process != std::process::id() || front == bar || Some(front) == stage
        };
        if is_wanted && !self.has_escape.get() {
            // SAFETY: the window belongs to this thread. Fails when another program has the key.
            let result = unsafe { RegisterHotKey(Some(bar), ESCAPE_HOTKEY, MOD_NOREPEAT, VK_ESCAPE.0.into()) };
            self.has_escape.set(result.is_ok());
        } else if !is_wanted {
            self.release_escape();
        }
    }

    fn release_escape(&self) {
        if self.has_escape.replace(false) {
            // SAFETY: registered for this window, which is still open.
            let _ = unsafe { UnregisterHotKey(Some(self.bar_handle()), ESCAPE_HOTKEY) };
        }
    }
}

impl Drop for RecordingUi {
    fn drop(&mut self) {
        self.finish();
    }
}

/// Opens a video, after the current event because it can take a moment.
fn open_later(path: &Path, failed: impl FnOnce() + 'static) {
    let path = path.to_owned();
    defer(move || {
        if !path.is_file() || !minimalad_win32::shell::open(&path.to_string_lossy()) {
            failed();
        }
    });
}
