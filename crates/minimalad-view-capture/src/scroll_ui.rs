//! The bar, the frame and the handle around an area while its content is scrolled and joined.
//!
//! The capture runs on a worker thread. All windows here are small, drawn by the CPU, never activated, and invisible
//! to screenshots.

use std::cell::RefCell;
use std::rc::{Rc, Weak};
use std::sync::{Arc, Mutex};

use minimalad_capture::scroll::{
    self, ScrollControl, ScrollEvent, ScrollResult, bar_bounds, border_width, frame_bounds, grip_bounds,
};
use minimalad_capture::{MonitorArea, PixelRect};
use minimalad_core::i18n::t;
use minimalad_toolkit::tray::cursor_position;
use minimalad_toolkit::ui::{Cursor, NodeInfo};
use minimalad_toolkit::widgets::SMALL;
use minimalad_toolkit::window::{Kind, Place};
use minimalad_toolkit::{
    ButtonKind, Color, Id, Role, Task, TextStyle, Ui, View, Window, WindowOptions, defer, pt, rect,
};
use windows::Win32::Foundation::{LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::{MOD_NOREPEAT, RegisterHotKey, UnregisterHotKey, VK_ESCAPE};
use windows::Win32::UI::WindowsAndMessaging::WM_HOTKEY;

use crate::services::Services;

const ESCAPE_ID: i32 = 0x4D42;
const LINE: Color = Color::rgb(0x3285FF);
/// Bar and handle lie on foreign content, as the labels of the overlay do.
const BAR: Color = Color::rgb(0x132037);
const QUIET: Color = Color::rgb(0xCBD9ED);

type Finished = Result<ScrollResult, String>;

pub struct ScrollSession {
    control: Arc<ScrollControl>,
    bar: Window,
    grip: Window,
    frame: Vec<Window>,
    monitor: MonitorArea,
}

fn to_rect(r: PixelRect) -> RECT {
    RECT { left: r.x, top: r.y, right: r.right(), bottom: r.bottom() }
}

/// The frame as four thin strips: one window of the size of the area could take tens of megabytes.
fn strips(area: PixelRect, scale: f64) -> [PixelRect; 4] {
    let (f, b) = (frame_bounds(area, scale), border_width(scale));
    [
        PixelRect::new(f.x, f.y, f.width, b),
        PixelRect::new(f.x, f.bottom() - b, f.width, b),
        PixelRect::new(f.x, f.y + b, b, f.height - 2 * b),
        PixelRect::new(f.right() - b, f.y + b, b, f.height - 2 * b),
    ]
}

impl ScrollSession {
    /// `area` in screen pixels. `finish` runs when the windows are gone.
    pub fn start(
        services: &Services,
        area: PixelRect,
        monitor: MonitorArea,
        finish: impl FnOnce(Finished) + 'static,
    ) -> windows::core::Result<Rc<Self>> {
        let control = Arc::new(ScrollControl::new(area, monitor));
        let options = |place: PixelRect, click_through: bool| WindowOptions {
            title: t("ShotScroll").to_string(),
            kind: Kind::Overlay,
            place: Place::Exact(to_rect(place)),
            topmost: true,
            software: true,
            no_activate: true,
            click_through,
            hidden_from_capture: services.hide_from_capture,
            show: false,
            ..WindowOptions::default()
        };
        let frame = strips(area, monitor.scale)
            .into_iter()
            .map(|place| Window::open(options(place, true), Rc::new(RefCell::new(Strip))))
            .collect::<windows::core::Result<Vec<_>>>()?;
        let grip = Grip { control: control.clone(), dragging: false, session: Weak::new() };
        let grip_view = Rc::new(RefCell::new(grip));
        let grip = Window::open(options(grip_bounds(area, monitor), false), grip_view.clone())?;
        let bar_view = Rc::new(RefCell::new(Bar {
            control: control.clone(),
            events: Arc::default(),
            work: Task::default(),
            session: Weak::new(),
            finish: Some(Box::new(finish)),
            status: "ShotScrollRunning",
            hint: "ShotScrollRunningHint",
            size: (area.width as usize, area.height as usize),
            adjusting: false,
            escape: false,
        }));
        let bar = Window::open(options(bar_bounds(area, monitor), false), bar_view.clone())?;

        let session = Rc::new(Self { control: control.clone(), bar: bar.clone(), grip, frame, monitor });
        grip_view.borrow_mut().session = Rc::downgrade(&session);
        {
            let mut view = bar_view.borrow_mut();
            view.session = Rc::downgrade(&session);
            // Works while another program has the keyboard. Without it the button still ends the capture.
            view.escape = services.register_hotkeys
                // SAFETY: the window belongs to this thread.
                && unsafe {
                    // A held key counts once: the second press has another meaning.
                    RegisterHotKey(Some(bar.hwnd()), ESCAPE_ID, MOD_NOREPEAT, VK_ESCAPE.0.into())
                }
                .is_ok();
            let (events, waker) = (view.events.clone(), bar.waker());
            let host = services.scroll_host.clone();
            view.work.start(&bar.waker(), move || {
                let mut tell = |event| {
                    events.lock().unwrap_or_else(|e| e.into_inner()).push(event);
                    waker.wake();
                };
                scroll::run(&control, &mut *host(), &mut tell).map_err(|e| e.to_string())
            });
        }
        for strip in &session.frame {
            strip.show();
        }
        bar.show();
        Ok(session)
    }

    /// Ends it as if the user was done.
    pub fn close(&self) {
        self.control.close();
    }

    /// The bar, the handle and the four sides of the frame.
    pub fn windows(&self) -> Vec<Window> {
        [&self.bar, &self.grip].into_iter().chain(&self.frame).cloned().collect()
    }

    pub fn restyle(&self) {
        self.bar.restyle();
        self.grip.restyle();
    }

    fn place(&self, area: PixelRect) {
        for (strip, place) in self.frame.iter().zip(strips(area, self.monitor.scale)) {
            strip.set_bounds(to_rect(place));
        }
        self.bar.set_bounds(to_rect(bar_bounds(area, self.monitor)));
        self.grip.set_bounds(to_rect(grip_bounds(area, self.monitor)));
    }

    fn close_windows(&self) {
        for window in self.frame.iter().chain([&self.grip, &self.bar]) {
            window.close();
        }
    }
}

struct Strip;

impl View for Strip {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        ui.scene.fill(ui.bounds(), LINE);
    }
}

struct Grip {
    control: Arc<ScrollControl>,
    dragging: bool,
    session: Weak<ScrollSession>,
}

impl View for Grip {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        let all = ui.bounds();
        let info = NodeInfo::new(Role::Slider, t("ShotScrollAdjustHint")).mouse_only();
        let response = ui.interact(Id::new("grip"), all, info);
        ui.set_cursor(Cursor::SizeNs);
        // The window moves along with the pointer, so only positions on the screen make sense.
        let y = cursor_position().1;
        if response.pressed {
            self.control.begin_drag(y);
            self.dragging = true;
        }
        if self.dragging {
            if !response.held {
                self.dragging = false;
                self.control.end_drag();
            } else if let (Some(area), Some(session)) = (self.control.drag_to(y), self.session.upgrade()) {
                defer(move || session.place(area));
            }
        }
        let k = all.h / 20.0;
        ui.scene.rounded(all.inset(0.5), 6.0 * k, LINE, Some((1.0, Color::WHITE)));
        let c = all.center();
        for side in [-1.0, 1.0] {
            let (tip, base) = (c.y + side * 7.0 * k, c.y + side * 2.5 * k);
            let arrow = [pt(c.x, tip), pt(c.x + 5.0 * k, base), pt(c.x - 5.0 * k, base)];
            ui.scene.polygon(arrow.into(), Color::WHITE, 0.0, Color::WHITE);
        }
    }
}

struct Bar {
    control: Arc<ScrollControl>,
    events: Arc<Mutex<Vec<ScrollEvent>>>,
    work: Task<Finished>,
    session: Weak<ScrollSession>,
    finish: Option<Box<dyn FnOnce(Finished)>>,
    status: &'static str,
    hint: &'static str,
    size: (usize, usize),
    adjusting: bool,
    escape: bool,
}

impl View for Bar {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        let all = ui.bounds();
        self.control.set_pointer_over_bar(ui.track_mouse(all).is_some());
        // The bar has a fixed size in the scale of its monitor.
        let k = all.h / scroll::BAR_SIZE.1 as f32;
        ui.scene.rounded(all, 10.0 * k, BAR, Some((1.0, LINE)));
        let mut area = all.inset_xy(12.0 * k, 0.0);
        let main = t(if self.adjusting { "ShotScrollDone" } else { "ShotScrollStop" });
        let mut buttons = vec![("done", main, ButtonKind::Primary)];
        if self.adjusting {
            buttons.push(("more", t("ShotScrollContinue"), ButtonKind::Secondary));
        }
        for (id, text, kind) in buttons {
            let place = area.cut_right(ui.button_width(text, None).min(area.w * 0.4)).centered_height(32.0 * k);
            area.cut_right(8.0 * k);
            if ui.button(id, place, None, text, kind).clicked {
                if id == "done" { self.control.stop_or_finish() } else { self.control.keep_scrolling() }
            }
        }
        area.cut_right(4.0 * k);
        let mut top = rect(area.x, area.y + 9.0 * k, area.w, 20.0 * k);
        let bottom = rect(area.x, area.y + 30.0 * k, area.w, 18.0 * k);
        let size = format!("  ·  {} × {}", self.size.0, self.size.1);
        let (bold, small) = (TextStyle::size(13.0 * k).weight(600), TextStyle { size: SMALL.size * k, ..SMALL });
        let status = t(self.status);
        let needs = ui.measure(status, &bold, 0.0).w + 1.0;
        let size_width = ui.measure(&size, &small, 0.0).w + 1.0;
        ui.label(top.cut_left(needs.min(area.w - size_width)), status, bold, Color::WHITE);
        ui.label(top, size, small, QUIET);
        ui.label(bottom, t(self.hint), small, QUIET);
    }

    fn wake(&mut self) {
        let events = std::mem::take(&mut *self.events.lock().unwrap_or_else(|e| e.into_inner()));
        for event in events {
            match event {
                ScrollEvent::Status { status, hint, width, height } => {
                    self.status = status.unwrap_or(self.status);
                    self.hint = hint;
                    self.size = (width, height);
                }
                ScrollEvent::Adjusting(on) => {
                    self.adjusting = on;
                    let session = self.session.clone();
                    defer(move || {
                        if let Some(session) = session.upgrade() {
                            if on { session.grip.show() } else { session.grip.hide() }
                        }
                    });
                }
                ScrollEvent::AreaChanged(area) => {
                    let session = self.session.clone();
                    defer(move || {
                        if let Some(session) = session.upgrade() {
                            session.place(area);
                        }
                    });
                }
            }
        }
        if let Some(result) = self.work.poll()
            && let Some(finish) = self.finish.take()
        {
            let session = self.session.clone();
            defer(move || {
                if let Some(session) = session.upgrade() {
                    session.close_windows();
                }
                finish(result);
            });
        }
    }

    /// Closing the bar ends the capture; the windows go when the worker is done.
    fn close(&mut self, _: &Window) -> bool {
        self.control.close();
        false
    }

    fn message(&mut self, window: &Window, message: u32, wparam: WPARAM, _: LPARAM) -> Option<LRESULT> {
        if message == WM_HOTKEY && wparam.0 as i32 == ESCAPE_ID {
            self.control.stop_or_finish();
            return Some(LRESULT(0));
        }
        if message == windows::Win32::UI::WindowsAndMessaging::WM_DESTROY && std::mem::take(&mut self.escape) {
            // SAFETY: registered for this window.
            let _ = unsafe { UnregisterHotKey(Some(window.hwnd()), ESCAPE_ID) };
        }
        None
    }
}

trait CenteredHeight {
    fn centered_height(self, h: f32) -> Self;
}

impl CenteredHeight for minimalad_toolkit::Rect {
    fn centered_height(self, h: f32) -> Self {
        self.centered(self.w, h)
    }
}
