//! A screenshot that stays on top of other windows.

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use minimalad_capture::{Bitmap, CaptureError, PixelRect, output};
use minimalad_core::i18n::t;
use minimalad_core::tf;
use minimalad_toolkit::renderer::Picture;
use minimalad_toolkit::tray::{NativeItem, cursor_position, native_menu};
use minimalad_toolkit::ui::{Cursor, NodeInfo};
use minimalad_toolkit::window::{Kind, Place};
use minimalad_toolkit::{
    Color, Event, Id, MouseButton, Point, Role, Task, Ui, View, Window, WindowOptions, defer, pt, rect,
};
use windows::Win32::Foundation::RECT;
use windows::Win32::UI::Input::KeyboardAndMouse::*;

use crate::annotations::picture;
use crate::saving;
use crate::services::Services;

const ZOOM_STEP: f64 = 1.1;
const ZOOM_LIMITS: (f64, f64) = (0.2, 5.0);
/// Bigger windows would need hundreds of megabytes.
const MOST_PIXELS: f64 = 24e6;
const OPACITY: [u8; 4] = [100, 80, 60, 40];

pub struct Hooks {
    pub recognize: Rc<dyn Fn(Bitmap)>,
    pub notify: Rc<dyn Fn(&str)>,
}

pub struct Pinned {
    this: Weak<RefCell<Pinned>>,
    window: Option<Window>,
    services: Services,
    hooks: Hooks,
    image: Bitmap,
    picture: Rc<Picture>,
    zoom: f64,
    opacity: u8,
    work: Task<Result<(), String>>,
}

#[derive(Clone, Copy)]
enum Action {
    Copy,
    Save,
    Menu,
    /// Wanted zoom and the point of the window that stays where it is, in pixels.
    Zoom(f64, (f64, f64)),
    Opacity(u8),
    Move(i32, i32),
    Close,
}

impl Pinned {
    /// `at` is where the picture comes from, in screen pixels.
    pub fn open(services: Services, hooks: Hooks, image: Bitmap, at: PixelRect) -> Result<Window, CaptureError> {
        let picture = picture(&image).ok_or(CaptureError::WrongSize)?;
        let view = Rc::new_cyclic(|this: &Weak<RefCell<Pinned>>| {
            RefCell::new(Pinned {
                this: this.clone(),
                window: None,
                services,
                hooks,
                picture,
                zoom: 1.0,
                opacity: 100,
                work: Task::default(),
                image,
            })
        });
        let options = WindowOptions {
            title: t("CapPinnedTitle").to_string(),
            kind: Kind::Overlay,
            // One pixel more on each side for the outline.
            place: Place::Exact(RECT {
                left: at.x - 1,
                top: at.y - 1,
                right: at.x + at.width + 1,
                bottom: at.y + at.height + 1,
            }),
            topmost: true,
            software: true,
            show: false,
            ..WindowOptions::default()
        };
        let window = Window::open(view.borrow().services.window(options), view.clone())?;
        view.borrow_mut().window = Some(window.clone());
        window.show();
        Ok(window)
    }

    fn later(&self, action: Action) {
        let this = self.this.clone();
        defer(move || {
            if let Some(this) = this.upgrade() {
                Self::run(&this, action);
            }
        });
    }

    /// Outside of the view, because sizes, menus and dialogs send messages to it.
    fn run(this: &Rc<RefCell<Self>>, action: Action) {
        let Some(window) = this.borrow().window.clone().filter(Window::is_open) else { return };
        let (services, image) = {
            let me = this.borrow();
            (me.services.clone(), me.image.clone())
        };
        let owner = window.hwnd();
        match action {
            Action::Close => window.close(),
            Action::Copy => {
                let owner = owner.0 as isize;
                let work =
                    move || (services.copy_image)(owner, &image).map_err(|e| tf!("ShotCopyFailedFmt", e.to_string()));
                this.borrow_mut().work.start(&window.waker(), work);
            }
            Action::Save => {
                if let Some(path) = saving::ask(owner, &services.settings, &output::IMAGE_FILTERS, "png") {
                    let work =
                        move || output::write(&path, &image).map_err(|e| tf!("ShotSaveFailedFmt", e.to_string()));
                    this.borrow_mut().work.start(&window.waker(), work);
                }
            }
            Action::Move(x, y) => {
                let b = window.bounds();
                window.move_to(b.left + x, b.top + y);
            }
            Action::Opacity(opacity) => {
                this.borrow_mut().opacity = opacity;
                window.set_opacity((u32::from(opacity) * 255 / 100) as u8);
            }
            Action::Zoom(wanted, (x, y)) => {
                let (w, h) = (image.width() as f64, image.height() as f64);
                let most = ZOOM_LIMITS.1.min((MOST_PIXELS / (w * h)).sqrt().max(1.0));
                let zoom = wanted.clamp(ZOOM_LIMITS.0, most);
                let old = std::mem::replace(&mut this.borrow_mut().zoom, zoom);
                let b = window.bounds();
                let shift = |at: f64| (at - (at - 1.0) * zoom / old - 1.0).round() as i32;
                let (left, top) = (b.left + shift(x), b.top + shift(y));
                let size = |s: f64| ((s * zoom).round() as i32).max(8) + 2;
                window.set_bounds(RECT { left, top, right: left + size(w), bottom: top + size(h) });
            }
            Action::Menu => Self::menu(this, &window),
        }
    }

    fn menu(this: &Rc<RefCell<Self>>, window: &Window) {
        const OPACITY_IDS: u32 = 100;
        let (zoom, opacity) = {
            let me = this.borrow();
            (me.zoom, me.opacity)
        };
        let levels = OPACITY.iter().enumerate().map(|(i, level)| {
            NativeItem::new(OPACITY_IDS + i as u32, tf!("CapPercentFmt", i32::from(*level))).checked(*level == opacity)
        });
        let items = [
            NativeItem::new(1, t("ShotCopy")),
            NativeItem::new(2, t("ShotSave")),
            NativeItem::new(3, t("ShotOcr")),
            NativeItem::Separator,
            NativeItem::new(4, t("CapOriginalSize")).enabled(zoom != 1.0),
            NativeItem::Submenu { text: t("CapOpacity").to_string(), items: levels.collect() },
            NativeItem::Separator,
            NativeItem::new(5, t("ShotClose")).default_item(),
        ];
        let action = match native_menu(window.hwnd(), cursor_position(), &items) {
            Some(1) => Action::Copy,
            Some(2) => Action::Save,
            Some(3) => {
                let (recognize, image) = {
                    let me = this.borrow();
                    (me.hooks.recognize.clone(), me.image.clone())
                };
                return recognize(image);
            }
            Some(4) => Action::Zoom(1.0, (1.0, 1.0)),
            Some(5) => Action::Close,
            Some(id) if id >= OPACITY_IDS => {
                Action::Opacity(OPACITY.get((id - OPACITY_IDS) as usize).copied().unwrap_or(100))
            }
            _ => return,
        };
        Self::run(this, action);
    }

    fn event(&mut self, ui: &mut Ui<'_>, mouse: Point) {
        let pixel = |p: Point| (f64::from(p.x * ui.scale), f64::from(p.y * ui.scale));
        let middle = pixel(ui.bounds().center());
        match *ui.event() {
            Event::MouseDown { button: MouseButton::Left, clicks: 2 } => self.later(Action::Close),
            Event::MouseDown { button: MouseButton::Left, .. } => {
                if let Some(window) = &self.window {
                    window.begin_drag();
                }
            }
            Event::MouseUp { button: MouseButton::Right } => self.later(Action::Menu),
            Event::Wheel { lines, horizontal: false } => {
                // SAFETY: reads the keyboard state of this thread.
                if unsafe { GetKeyState(VK_CONTROL.0.into()) } < 0 {
                    let next = i32::from(self.opacity) + if lines > 0.0 { 10 } else { -10 };
                    self.later(Action::Opacity(next.clamp(20, 100) as u8));
                } else {
                    let step = if lines > 0.0 { ZOOM_STEP } else { 1.0 / ZOOM_STEP };
                    self.later(Action::Zoom(self.zoom * step, pixel(mouse)));
                }
            }
            Event::Key(key) => {
                let step = if key.ctrl { 10 } else { 1 };
                let action = match VIRTUAL_KEY(key.code) {
                    VK_ESCAPE => Action::Close,
                    _ if key.ctrl('C') => Action::Copy,
                    _ if key.ctrl('S') => Action::Save,
                    VK_LEFT => Action::Move(-step, 0),
                    VK_RIGHT => Action::Move(step, 0),
                    VK_UP => Action::Move(0, -step),
                    VK_DOWN => Action::Move(0, step),
                    VK_ADD | VK_OEM_PLUS => Action::Zoom(self.zoom * ZOOM_STEP, middle),
                    VK_SUBTRACT | VK_OEM_MINUS => Action::Zoom(self.zoom / ZOOM_STEP, middle),
                    VK_0 | VK_NUMPAD0 => Action::Zoom(1.0, middle),
                    VK_APPS => Action::Menu,
                    VK_F10 if key.shift => Action::Menu,
                    _ => return,
                };
                ui.take_event();
                self.later(action);
            }
            _ => {}
        }
    }
}

impl View for Pinned {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        let all = ui.bounds();
        let mut info = NodeInfo::new(Role::Image, t("CapPinnedTitle"));
        info.keyboard_click = false;
        ui.interact(Id::new("picture"), all, info);
        ui.set_focus("picture");
        ui.set_cursor(Cursor::Move);
        self.event(ui, ui.mouse().unwrap_or(pt(0.0, 0.0)));

        let one = 1.0 / ui.scale;
        ui.scene.rounded(all, 0.0, Color::TRANSPARENT, Some((one, ui.colors.accent)));
        let source = rect(0.0, 0.0, self.picture.width as f32, self.picture.height as f32);
        ui.scene.picture(all.inset(one), &self.picture, source, self.zoom != 1.0, 1.0);
    }

    fn wake(&mut self) {
        if let Some(Err(message)) = self.work.poll() {
            (self.hooks.notify)(&message);
        }
    }
}
