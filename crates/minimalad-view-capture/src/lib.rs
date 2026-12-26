//! Screenshots as the user sees them: choosing and annotating an area, scrolling captures, pictures pinned to the
//! screen, text recognition, their settings and the page of the main window. The work on pictures is done by
//! `minimalad-capture` and `minimalad-ocr`.
//!
//! The application makes one [`CaptureUi`] and hands it to the tray and the [`ScreenshotPage`].

mod annotations;
mod frame;
mod hotkeys;
mod overlay;
mod page;
mod pinned;
mod saving;
mod scroll_result;
mod scroll_ui;
mod services;
mod settings;
mod symbols;
mod text_area;
mod text_window;
mod timer;
mod toolbar;

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::Duration;

use minimalad_capture::{Bitmap, CaptureError, MonitorArea, PixelRect, ScreenCapture};
use minimalad_core::i18n::t;
use minimalad_core::tf;
use minimalad_toolkit::Window;
use minimalad_toolkit::renderer::gpu::Gpu;
use windows::Win32::Foundation::HWND;

pub use hotkeys::{HotkeyResponse, hotkey_field, hotkey_field_width, is_recording_hotkey, on_hotkey_recording};
pub use minimalad_capture::{Hotkey, HotkeyKind};
pub use page::{ScreenshotPage, ScreenshotPageHost};
#[doc(hidden)]
pub use services::Services;

use hotkeys::Hotkeys;
use overlay::{Outcome, Overlay};
use pinned::Pinned;
use scroll_result::ScrollWindow;
use scroll_ui::ScrollSession;
use text_window::TextWindow;

/// How a screenshot starts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CaptureKind {
    /// Nothing is selected; a click takes the window below the pointer.
    #[default]
    Area,
    /// The monitor with the pointer is selected.
    FullScreen,
    /// The active window is selected.
    Window,
    /// The chosen area is scrolled and joined to one tall picture.
    Scrolling,
}

/// What screenshots tell the application. All run on the UI thread, outside of any view.
pub struct CaptureHooks {
    /// A translated message for a notification: something went wrong.
    pub notify: Box<dyn Fn(&str)>,
    /// The recording shortcut was pressed.
    pub record: Box<dyn Fn()>,
}

type Done = Box<dyn FnOnce()>;

enum Active {
    No,
    Starting,
    Overlay(Window),
    Scrolling(Rc<ScrollSession>),
}

/// Everything around screenshots. One for each application.
pub struct CaptureUi {
    this: Weak<Self>,
    hooks: CaptureHooks,
    services: Services,
    hotkeys: Rc<Hotkeys>,
    active: RefCell<Active>,
    done: RefCell<Option<Done>>,
    /// The graphics device while the overlay is open.
    gpu: RefCell<Option<Rc<Gpu>>>,
    /// Pinned pictures and results. Closed ones are dropped when the next one opens.
    windows: RefCell<Vec<Window>>,
    settings: RefCell<Option<Window>>,
    closed: Cell<bool>,
}

impl CaptureUi {
    /// Registers both shortcuts. [`CaptureUi::report_hotkeys`] tells the user about the ones that do not work.
    pub fn new(hooks: CaptureHooks) -> windows::core::Result<Rc<Self>> {
        Self::with_services(hooks, Services::real())
    }

    #[doc(hidden)]
    pub fn with_services(hooks: CaptureHooks, services: Services) -> windows::core::Result<Rc<Self>> {
        let target: Rc<RefCell<Weak<Self>>> = Rc::default();
        let receiver = target.clone();
        let pressed = move |kind| {
            let this = receiver.borrow().clone();
            minimalad_toolkit::defer(move || {
                if let Some(this) = this.upgrade() {
                    this.pressed(kind);
                }
            });
        };
        let hotkeys = Hotkeys::new(services.settings.clone(), services.register_hotkeys, pressed)?;
        let ui = Rc::new_cyclic(|this| Self {
            this: this.clone(),
            hooks,
            services,
            hotkeys,
            active: RefCell::new(Active::No),
            done: RefCell::default(),
            gpu: RefCell::default(),
            windows: RefCell::default(),
            settings: RefCell::default(),
            closed: Cell::new(false),
        });
        *target.borrow_mut() = Rc::downgrade(&ui);
        Ok(ui)
    }

    fn pressed(&self, kind: HotkeyKind) {
        match kind {
            HotkeyKind::Recording => (self.hooks.record)(),
            HotkeyKind::Screenshot => {
                let kind =
                    if self.services.settings.selects_window() { CaptureKind::Window } else { CaptureKind::Area };
                self.start(kind, Duration::ZERO, || {});
            }
        }
    }

    // --- Shortcuts --------------------------------------------------------------------------------------------

    /// The chosen shortcut, whether it works or not.
    pub fn hotkey(&self, kind: HotkeyKind) -> Hotkey {
        self.hotkeys.values()[usize::from(kind == HotkeyKind::Recording)]
    }

    pub fn is_hotkey_registered(&self, kind: HotkeyKind) -> bool {
        self.hotkeys.working(kind).is_some()
    }

    /// Texts such as `Ctrl+F1` for the screenshot and the recording, `None` for one that does not work. Cheap.
    pub fn hotkey_texts(&self) -> (Option<String>, Option<String>) {
        let text = |kind| self.hotkeys.working(kind).map(|h| h.display_text());
        (text(HotkeyKind::Screenshot), text(HotkeyKind::Recording))
    }

    /// Notifies about shortcuts that another program uses. For the start of the application.
    pub fn report_hotkeys(&self) {
        for kind in settings::KINDS {
            if !self.is_hotkey_registered(kind) {
                (self.hooks.notify)(&settings::in_use(kind, self.hotkey(kind)));
            }
        }
    }

    // --- Taking a screenshot ----------------------------------------------------------------------------------

    /// From the choice of the area until the end of a scrolling capture.
    pub fn is_active(&self) -> bool {
        !matches!(*self.active.borrow(), Active::No)
    }

    /// Lets the user choose an area. See [`CaptureUi::start`].
    pub fn capture(&self, delay: Duration, done: impl FnOnce() + 'static) {
        self.start(CaptureKind::Area, delay, done);
    }

    /// Takes a screenshot after `delay`, which gives a menu or window time to disappear. `done` runs when the screen
    /// belongs to the user again; result windows may still be open. While another screenshot is active, that one
    /// comes to the front and `done` runs at once. Do not call it from inside of a view.
    pub fn start(&self, kind: CaptureKind, delay: Duration, done: impl FnOnce() + 'static) {
        if self.is_active() || self.closed.get() {
            if let Active::Overlay(window) = &*self.active.borrow() {
                window.show();
            }
            return done();
        }
        *self.active.borrow_mut() = Active::Starting;
        *self.done.borrow_mut() = Some(Box::new(done));
        let this = self.this.clone();
        let begin = move || {
            if let Some(this) = this.upgrade()
                && let Err(e) = this.open_overlay(kind)
            {
                this.failed(&e.to_string());
            }
        };
        if delay.is_zero() { begin() } else { timer::after(delay, begin) }
    }

    fn open_overlay(&self, kind: CaptureKind) -> Result<(), CaptureError> {
        if self.closed.get() {
            self.finish();
            return Ok(());
        }
        // Before the overlay becomes the active window itself.
        let active = if kind == CaptureKind::Window { (self.services.active_window)() } else { None };
        // The graphics device takes about as long as the picture.
        let take = self.services.take.clone();
        let (shot, gpu) = std::thread::scope(|scope| {
            let picture = scope.spawn(move || take());
            let gpu = Gpu::shared();
            (picture.join(), gpu)
        });
        let shot: ScreenCapture = shot.unwrap_or(Err(CaptureError::OutOfMemory))?;
        let this = self.this.clone();
        let window = Overlay::show(self.services.clone(), shot, kind, active, move |outcome| {
            if let Some(this) = this.upgrade() {
                this.overlay_closed(outcome);
            }
        })?;
        *self.active.borrow_mut() = Active::Overlay(window);
        *self.gpu.borrow_mut() = gpu.ok();
        Ok(())
    }

    fn overlay_closed(&self, outcome: Outcome) {
        // Other windows may keep the device alive, and with it the buffers for the big picture.
        if let Some(gpu) = self.gpu.borrow_mut().take() {
            gpu.trim();
        }
        if self.closed.get() {
            return self.finish();
        }
        match outcome {
            Outcome::Done => self.finish(),
            Outcome::Scroll(area, monitor) => {
                *self.active.borrow_mut() = Active::Starting;
                let this = self.this.clone();
                // The program below has to paint itself again first.
                timer::after(Duration::from_millis(200), move || {
                    if let Some(this) = this.upgrade() {
                        this.scroll(area, monitor);
                    }
                });
            }
            Outcome::Recognize(picture) => {
                self.finish();
                self.recognize(picture);
            }
            Outcome::Pin(picture, place) => {
                self.finish();
                let this = self.this.clone();
                let hooks = pinned::Hooks {
                    recognize: {
                        let this = this.clone();
                        Rc::new(move |picture| {
                            if let Some(this) = this.upgrade() {
                                this.recognize(picture);
                            }
                        })
                    },
                    notify: Rc::new(move |text| {
                        if let Some(this) = this.upgrade() {
                            (this.hooks.notify)(text);
                        }
                    }),
                };
                self.keep(Pinned::open(self.services.clone(), hooks, picture, place).map_err(|e| e.to_string()));
            }
        }
    }

    fn scroll(&self, area: PixelRect, monitor: MonitorArea) {
        if self.closed.get() {
            return self.finish();
        }
        let this = self.this.clone();
        let session = ScrollSession::start(&self.services, area, monitor, move |result| {
            let Some(this) = this.upgrade() else { return };
            match result {
                Ok(result) => {
                    this.finish();
                    if !this.closed.get() {
                        let window = ScrollWindow::open(this.services.clone(), result.picture, result.note);
                        this.keep(window.map_err(|e| e.to_string()));
                    }
                }
                Err(e) => this.failed(&e),
            }
        });
        match session {
            Ok(session) => *self.active.borrow_mut() = Active::Scrolling(session),
            Err(e) => self.failed(&e.to_string()),
        }
    }

    /// Everything that is open now, for tests.
    #[doc(hidden)]
    pub fn open_windows(&self) -> Vec<Window> {
        let mut all = match &*self.active.borrow() {
            Active::Overlay(window) => vec![window.clone()],
            Active::Scrolling(session) => session.windows(),
            Active::No | Active::Starting => Vec::new(),
        };
        all.extend(self.windows.borrow().iter().chain(self.settings.borrow().iter()).cloned());
        all.retain(Window::is_open);
        all
    }

    fn recognize(&self, picture: Bitmap) {
        self.keep(TextWindow::open(self.services.clone(), picture).map_err(|e| e.to_string()));
    }

    fn keep(&self, window: Result<Window, String>) {
        match window {
            Ok(window) => {
                let mut windows = self.windows.borrow_mut();
                windows.retain(Window::is_open);
                windows.push(window);
            }
            Err(e) => (self.hooks.notify)(&tf!("ShotCaptureFailedFmt", e)),
        }
    }

    fn failed(&self, reason: &str) {
        self.finish();
        if !self.closed.get() {
            (self.hooks.notify)(&tf!("ShotCaptureFailedFmt", reason));
        }
    }

    fn finish(&self) {
        *self.active.borrow_mut() = Active::No;
        let done = self.done.borrow_mut().take();
        if let Some(done) = done {
            done();
        }
    }

    // --- Settings ---------------------------------------------------------------------------------------------

    /// Opens the settings for screenshots and recordings above `owner`, or brings them to the front.
    /// Do not call it from inside of a view.
    pub fn open_settings(&self, owner: Option<HWND>) {
        if let Some(window) = self.settings.borrow().as_ref().filter(|w| w.is_open()) {
            return window.show();
        }
        match settings::Dialog::open(&self.services, self.hotkeys.clone(), owner) {
            Ok(window) => *self.settings.borrow_mut() = Some(window),
            Err(e) => (self.hooks.notify)(&format!("{}: {e}", t("ShotSettingsTitle"))),
        }
    }

    /// The page "Screenshot" for the main window.
    pub fn page(&self, host: ScreenshotPageHost) -> Option<ScreenshotPage> {
        let editor = settings::Editor::new(self.services.settings.clone(), self.hotkeys.clone(), true);
        Some(ScreenshotPage::new(self.this.upgrade()?, editor, host))
    }

    /// The theme or the language changed. Call it after both are set.
    pub fn restyle(&self) {
        let active = self.active.borrow();
        match &*active {
            Active::Overlay(window) => window.restyle(),
            Active::Scrolling(session) => session.restyle(),
            Active::No | Active::Starting => {}
        }
        if let Some(window) = &*self.settings.borrow() {
            window.set_title(t("ShotSettingsTitle"));
            window.restyle();
        }
        for window in &*self.windows.borrow() {
            window.restyle();
        }
    }

    /// Closes all windows and gives the shortcuts back. For the end of the application.
    pub fn close_all(&self) {
        self.closed.set(true);
        self.hotkeys.close();
        let active = std::mem::replace(&mut *self.active.borrow_mut(), Active::No);
        match active {
            Active::Overlay(window) => window.close(),
            Active::Scrolling(session) => session.close(),
            Active::No | Active::Starting => {}
        }
        let windows = std::mem::take(&mut *self.windows.borrow_mut());
        for window in windows.iter().chain(self.settings.borrow_mut().take().iter()) {
            window.close();
        }
    }
}
