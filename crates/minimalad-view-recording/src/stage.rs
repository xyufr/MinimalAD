//! The window over all monitors in which the user chooses the area, and then adjusts it until the recording starts.
//!
//! While choosing, it dims the live screen and takes the whole mouse. While adjusting, its window region is only the
//! frame with its handles, so the programs below can be used and prepared.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use minimalad_core::i18n::t;
use minimalad_core::tf;
use minimalad_recording::{Edges, Monitor, PixelRect};
use minimalad_toolkit::{Color, Scene, TextStyle, rect, theme, window::text_engine};
use minimalad_win32::wide;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, Result, w};

use crate::area::{self, Frame, Grab, scaled};
use crate::layers::{Bitmap, Layer, Layers};

/// Dims whatever is on the screen, so it does not depend on the theme.
const DIM: Color = Color(0x8A08_101E);
const LABEL: TextStyle = TextStyle::size(12.0).weight(600);
const HINT: TextStyle = TextStyle::size(13.0);
const LABEL_HEIGHT: f32 = 26.0;
const HINT_HEIGHT: f32 = 38.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StageEvent {
    /// The user chose this area. The stage waits for [`Stage::edit`] or its end.
    Chosen(PixelRect),
    /// The area is moved or resized.
    Changed(PixelRect),
    /// The user let go of the frame, or used the keyboard.
    Settled(PixelRect),
    Start,
    Cancel,
    /// The keyboard goes to the bar.
    ToBar,
    /// The frame came to the front, and above the bar.
    Raised,
}

#[derive(Clone, Copy)]
struct Drag {
    grab: Grab,
    from: (i32, i32),
    area: PixelRect,
}

#[derive(Clone, Copy)]
enum Mode {
    Choosing { from: Option<(i32, i32)>, to: (i32, i32) },
    Editing { area: PixelRect, drag: Option<Drag> },
}

/// How the windows behave; tests keep them inside of a window of their own.
#[derive(Clone, Debug, Default)]
pub struct StageOptions {
    /// Instead of all monitors.
    pub screen: Option<PixelRect>,
    /// Screenshots see the overlay.
    pub capturable: bool,
    pub no_activate: bool,
}

pub struct Stage {
    hwnd: Cell<HWND>,
    options: StageOptions,
    screen: Cell<PixelRect>,
    monitors: RefCell<Vec<Monitor>>,
    mode: Cell<Mode>,
    parts: RefCell<Option<Parts>>,
    handler: Box<dyn Fn(StageEvent)>,
}

struct Parts {
    dims: [Layer; 4],
    lines: [Layer; 4],
    marks: [Layer; 8],
    grip: Layer,
    label: Layer,
    hint: Layer,
    hint_size: (i32, i32),
    mark_picture: Option<Bitmap>,
    grip_picture: Option<Bitmap>,
    /// What the symbols were drawn for.
    scale: f64,
    label_text: (String, f64),
    label_size: (i32, i32),
    layers: Layers,
}

fn array<const N: usize>(layers: &Layers) -> Result<[Layer; N]> {
    let list = (0..N).map(|_| layers.add()).collect::<Result<Vec<_>>>()?;
    // The list has exactly this length.
    list.try_into().map_err(|_| windows::core::Error::empty())
}

impl Parts {
    fn new(hwnd: HWND) -> Result<Self> {
        let layers = Layers::new(hwnd)?;
        let parts = Self {
            dims: array(&layers)?,
            lines: array(&layers)?,
            marks: array(&layers)?,
            grip: layers.add()?,
            label: layers.add()?,
            hint: layers.add()?,
            hint_size: (0, 0),
            mark_picture: None,
            grip_picture: None,
            scale: 0.0,
            label_text: Default::default(),
            label_size: (0, 0),
            layers,
        };
        let (dim, accent) = (parts.layers.color(DIM)?, parts.layers.color(theme::palette().accent)?);
        for layer in &parts.dims {
            layer.set(Some(&dim))?;
        }
        for layer in &parts.lines {
            layer.set(Some(&accent))?;
        }
        Ok(parts)
    }

    fn draw_hint(&mut self, scale: f64) -> Result<()> {
        let (text, cancel) = (t("RecordDragHint"), t("RecordCancelReadyHint"));
        let engine = text_engine();
        let measure = |text: &str| engine.measure(text, &HINT, 0.0).w.ceil() + 2.0;
        let (text_width, cancel_width) = (measure(text), measure(cancel));
        let width = 16.0 + 11.0 + 10.0 + text_width + 16.0 + cancel_width + 16.0;
        let c = theme::palette();
        let mut scene = Scene::new();
        let all = rect(0.0, 0.0, width, HINT_HEIGHT);
        scene.rounded(all.inset(0.5), HINT_HEIGHT / 2.0, c.popup, Some((1.0, c.popup_border)));
        let mut inside = all.inset_xy(16.0, 0.0);
        scene.ellipse(inside.cut_left(11.0).centered(11.0, 11.0), c.danger, None);
        inside.cut_left(10.0);
        scene.text(inside.cut_left(text_width), text, HINT, c.text);
        inside.cut_left(16.0);
        scene.text(inside, cancel, HINT, c.text_secondary);
        self.hint_size = (scaled(width.into(), scale), scaled(HINT_HEIGHT.into(), scale));
        self.hint.set(Some(&self.layers.picture(self.hint_size, scale, &scene)?))
    }

    fn draw_label(&mut self, text: String, scale: f64) -> Result<()> {
        if self.label_text.0 == text && self.label_text.1 == scale {
            return Ok(());
        }
        let c = theme::palette();
        let width = text_engine().measure(&text, &LABEL, 0.0).w.ceil() + 20.0;
        let mut scene = Scene::new();
        let all = rect(0.0, 0.0, width, LABEL_HEIGHT);
        scene.rounded(all.inset(0.5), 6.0, c.popup, Some((1.0, c.popup_border)));
        scene.text(all, text.as_str(), LABEL.center(), c.text);
        self.label_size = (scaled(width.into(), scale), scaled(LABEL_HEIGHT.into(), scale));
        self.label.set(Some(&self.layers.picture(self.label_size, scale, &scene)?))?;
        self.label_text = (text, scale);
        Ok(())
    }

    /// Handles and the symbol for moving, again when the frame reaches a monitor with another scale.
    fn draw_symbols(&mut self, scale: f64) -> Result<()> {
        if self.scale == scale {
            return Ok(());
        }
        let c = theme::palette();
        let mut scene = Scene::new();
        scene.rounded(rect(0.0, 0.0, 11.0, 11.0).inset(1.0), 2.0, c.on_accent, Some((2.0, c.accent)));
        let size = scaled(11.0, scale);
        let mark = self.layers.picture((size, size), scale, &scene)?;
        for layer in &self.marks {
            layer.set(Some(&mark))?;
        }
        self.mark_picture = Some(mark);

        scene.clear();
        let all = rect(0.0, 0.0, 32.0, 32.0);
        scene.ellipse(all.inset(1.0), c.accent, Some((1.5, c.on_accent)));
        let arrows = "M8,0 V16 M0,8 H16 M5.5,2.5 L8,0 L10.5,2.5 M5.5,13.5 L8,16 L10.5,13.5 M2.5,5.5 L0,8 L2.5,10.5 \
                      M13.5,5.5 L16,8 L13.5,10.5";
        scene.path(all.centered(16.0, 16.0), 16.0, arrows, None, Some((1.5, c.on_accent)));
        let size = scaled(32.0, scale);
        let grip = self.layers.picture((size, size), scale, &scene)?;
        self.grip.set(Some(&grip))?;
        self.grip_picture = Some(grip);
        self.scale = scale;
        Ok(())
    }
}

/// With the scale the other windows use, which checks may override.
fn monitors() -> Vec<Monitor> {
    let mut monitors = minimalad_recording::monitors();
    for m in &mut monitors {
        let (_, _, dpi) = minimalad_toolkit::window::monitor_at((m.bounds.x, m.bounds.y));
        m.scale = f64::from(dpi) / 96.0;
    }
    monitors
}

fn virtual_screen() -> PixelRect {
    monitors().iter().fold(PixelRect::default(), |all, m| all.union(&m.bounds))
}

impl Stage {
    /// Opens the window dimmed, to choose an area.
    pub fn open(options: StageOptions, handler: impl Fn(StageEvent) + 'static) -> Result<Rc<Self>> {
        const NAME: PCWSTR = w!("MinimalAD.RecordingArea");
        let screen = options.screen.unwrap_or_else(virtual_screen);
        let capturable = options.capturable;
        let no_activate = options.no_activate;
        let stage = Rc::new(Self {
            hwnd: Cell::default(),
            options,
            screen: Cell::new(screen),
            monitors: RefCell::new(monitors()),
            mode: Cell::new(Mode::Choosing { from: None, to: minimalad_toolkit::tray::cursor_position() }),
            parts: RefCell::default(),
            handler: Box::new(handler),
        });
        let title = wide(t("RecordDragHint"));
        // SAFETY: the class has a static name; registering it again fails without harm. The window gets one count of
        // the stage, which it returns in WM_NCDESTROY.
        let hwnd = unsafe {
            let instance = GetModuleHandleW(None)?.into();
            let class = WNDCLASSW {
                lpfnWndProc: Some(procedure),
                hInstance: instance,
                lpszClassName: NAME,
                ..Default::default()
            };
            RegisterClassW(&class);
            let mut style = WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOREDIRECTIONBITMAP;
            if no_activate {
                style |= WS_EX_NOACTIVATE;
            }
            let hwnd = CreateWindowExW(
                style,
                NAME,
                PCWSTR(title.as_ptr()),
                WS_POPUP,
                screen.x,
                screen.y,
                screen.width,
                screen.height,
                None,
                None,
                Some(instance),
                None,
            )?;
            stage.hwnd.set(hwnd);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, Rc::into_raw(stage.clone()) as isize);
            if !capturable {
                let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
            }
            hwnd
        };
        let shown = Parts::new(hwnd).and_then(|parts| {
            *stage.parts.borrow_mut() = Some(parts);
            stage.arrange()
        });
        if let Err(error) = shown {
            stage.close();
            return Err(error);
        }
        // SAFETY: plain calls for the window above.
        unsafe {
            if no_activate {
                let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            } else {
                let _ = ShowWindow(hwnd, SW_SHOW);
                stage.activate();
            }
        }
        Ok(stage)
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd.get()
    }

    pub fn activate(&self) {
        // SAFETY: plain calls for an own window; Windows may refuse the first one.
        unsafe {
            let _ = SetForegroundWindow(self.hwnd());
            let _ = SetFocus(Some(self.hwnd()));
        }
    }

    pub fn close(&self) {
        let hwnd = self.hwnd();
        if !hwnd.is_invalid() {
            // SAFETY: the window exists and belongs to this thread.
            let _ = unsafe { DestroyWindow(hwnd) };
        }
    }

    pub fn screen(&self) -> PixelRect {
        self.screen.get()
    }

    pub fn monitor_of(&self, area: &PixelRect) -> Monitor {
        area::monitor_of(&self.monitors.borrow(), area).unwrap_or(Monitor {
            bounds: self.screen(),
            scale: 1.0,
            is_primary: true,
        })
    }

    /// Shows the frame with handles around `area` instead of dimming the screen.
    pub fn edit(&self, area: PixelRect) -> Result<()> {
        self.mode.set(Mode::Editing { area, drag: None });
        let title = wide(t("RecUiKeys"));
        // SAFETY: the text is null-terminated.
        let _ = unsafe { SetWindowTextW(self.hwnd(), PCWSTR(title.as_ptr())) };
        self.arrange()
    }

    /// The theme or the language changed.
    pub fn restyle(&self) -> Result<()> {
        // The old picture goes first, because a window has only one.
        self.parts.borrow_mut().take();
        *self.parts.borrow_mut() = Some(Parts::new(self.hwnd())?);
        self.arrange()
    }

    fn local(&self, r: &PixelRect) -> PixelRect {
        let screen = self.screen.get();
        r.moved(-screen.x, -screen.y)
    }

    fn arrange(&self) -> Result<()> {
        let mut parts = self.parts.borrow_mut();
        let Some(parts) = parts.as_mut() else { return Ok(()) };
        match self.mode.get() {
            Mode::Choosing { from, to } => self.arrange_choice(parts, from, to)?,
            Mode::Editing { area, drag } => self.arrange_frame(parts, area, drag.is_some())?,
        }
        parts.layers.commit()
    }

    fn arrange_choice(&self, parts: &mut Parts, from: Option<(i32, i32)>, to: (i32, i32)) -> Result<()> {
        let screen = self.screen.get();
        let selection = from.map(|from| area::between(from, to, &screen)).filter(|a| !a.is_empty());
        for (layer, r) in parts.dims.iter().zip(area::around(&screen, &selection.unwrap_or_default())) {
            layer.stretch(&self.local(&r))?;
        }
        let monitor = area::monitor_at(&self.monitors.borrow(), to.0, to.1);
        let monitor = monitor.unwrap_or_else(|| self.monitor_of(&screen));
        let bounds = monitor.bounds.intersect(&screen);
        let line = area::line_width(monitor.scale);
        // Without a selection the line shows which monitor a click would choose.
        let inside =
            PixelRect::new(bounds.x + line, bounds.y + line, bounds.width - 2 * line, bounds.height - 2 * line);
        for (layer, r) in parts.lines.iter().zip(area::outline(&selection.unwrap_or(inside), line)) {
            layer.stretch(&self.local(&r))?;
        }
        if let Some(selection) = selection {
            let scale = self.monitor_of(&selection).scale;
            parts.draw_label(tf!("RecUiSizeFmt", selection.width, selection.height), scale)?;
            let bounds = self.monitor_of(&selection).bounds.intersect(&screen);
            let place = area::place_label(&selection, parts.label_size, scaled(6.0, scale), &bounds);
            parts.label.stretch(&self.local(&place))?;
            parts.hint.stretch(&PixelRect::default())
        } else {
            parts.label.stretch(&PixelRect::default())?;
            if parts.hint_size.0 == 0 {
                parts.draw_hint(monitor.scale)?;
            }
            let (w, h) = parts.hint_size;
            let y = bounds.y + scaled(24.0, monitor.scale);
            parts.hint.stretch(&self.local(&PixelRect::new(bounds.x + (bounds.width - w) / 2, y, w, h)))
        }
    }

    fn arrange_frame(&self, parts: &mut Parts, area: PixelRect, is_dragging: bool) -> Result<()> {
        let screen = self.screen.get();
        let monitor = self.monitor_of(&area);
        let scale = monitor.scale;
        let hidden = PixelRect::default();
        for layer in &parts.dims {
            layer.stretch(&hidden)?;
        }
        parts.hint.stretch(&hidden)?;
        parts.draw_symbols(scale)?;
        let frame = Frame::new(&area, scale, &screen);
        for (layer, r) in parts.lines.iter().zip(&frame.lines) {
            layer.stretch(&self.local(r))?;
        }
        for (layer, r) in parts.marks.iter().zip(&frame.marks) {
            layer.stretch(&self.local(r))?;
        }
        parts.grip.stretch(&self.local(&frame.grip))?;
        parts.draw_label(tf!("RecUiSizeAndPlaceFmt", area.width, area.height, area.x, area.y), scale)?;
        let bounds = monitor.bounds.intersect(&screen);
        let label = area::place_label(&area, parts.label_size, scaled(12.0, scale), &bounds);
        parts.label.stretch(&self.local(&label))?;
        if is_dragging {
            // The mouse is captured, so the region only matters afterwards.
            self.set_region(None);
        } else {
            let grabs = frame.grabs.iter().map(|(r, _)| *r);
            self.set_region(Some(grabs.chain(frame.marks).chain([frame.grip, label]).collect()));
        }
        Ok(())
    }

    /// Where the window exists for the mouse. `None` means everywhere.
    fn set_region(&self, parts: Option<Vec<PixelRect>>) {
        // SAFETY: Windows owns the region after SetWindowRgn; the others are deleted here.
        unsafe {
            let region = parts.map(|parts| {
                let all = CreateRectRgn(0, 0, 0, 0);
                for r in parts {
                    let r = self.local(&r);
                    let one = CreateRectRgn(r.x, r.y, r.right(), r.bottom());
                    CombineRgn(Some(all), Some(all), Some(one), RGN_OR);
                    let _ = DeleteObject(one.into());
                }
                all
            });
            if SetWindowRgn(self.hwnd(), region, false) == 0
                && let Some(region) = region
            {
                let _ = DeleteObject(region.into());
            }
        }
    }

    fn tell(&self, event: StageEvent) {
        (self.handler)(event);
    }

    /// Drawing only fails when the graphics device is lost. Everything is made again then.
    fn update(&self) {
        if self.arrange().is_err() {
            let _ = self.restyle();
        }
    }

    fn point(&self, lparam: LPARAM) -> (i32, i32) {
        let screen = self.screen.get();
        (i32::from(lparam.0 as i16) + screen.x, i32::from((lparam.0 >> 16) as i16) + screen.y)
    }

    fn grab_at(&self, at: (i32, i32)) -> Option<Grab> {
        let Mode::Editing { area, drag } = self.mode.get() else { return None };
        if let Some(drag) = drag {
            return Some(drag.grab);
        }
        let frame = Frame::new(&area, self.monitor_of(&area).scale, &self.screen.get());
        // What else belongs to the region is the label.
        Some(frame.hit(at.0, at.1).unwrap_or(Grab::Move))
    }

    fn mouse_down(&self, at: (i32, i32)) {
        // SAFETY: released on button up; Windows releases it when the window goes away.
        unsafe { SetCapture(self.hwnd()) };
        match self.mode.get() {
            Mode::Choosing { .. } => self.mode.set(Mode::Choosing { from: Some(at), to: at }),
            Mode::Editing { area, .. } => {
                let drag = self.grab_at(at).map(|grab| Drag { grab, from: at, area });
                self.mode.set(Mode::Editing { area, drag });
            }
        }
        self.update();
    }

    fn mouse_moved(&self, at: (i32, i32)) {
        match self.mode.get() {
            Mode::Choosing { from, to } => {
                self.mode.set(Mode::Choosing { from, to: at });
                let monitor = |p: (i32, i32)| area::monitor_at(&self.monitors.borrow(), p.0, p.1);
                if from.is_some() || monitor(at) != monitor(to) {
                    self.update();
                }
            }
            Mode::Editing { area, drag: Some(drag) } => {
                let (dx, dy) = (at.0 - drag.from.0, at.1 - drag.from.1);
                let new = drag.grab.apply(drag.area, dx, dy, self.screen.get());
                if new != area {
                    self.mode.set(Mode::Editing { area: new, drag: Some(drag) });
                    self.update();
                    self.tell(StageEvent::Changed(new));
                }
            }
            Mode::Editing { .. } => {}
        }
    }

    fn mouse_up(&self, at: (i32, i32)) {
        let mode = self.mode.get();
        self.end_drag();
        // SAFETY: plain call.
        let _ = unsafe { ReleaseCapture() };
        if let Mode::Choosing { from: Some(from), .. } = mode {
            let chosen = area::chosen(from, at, &self.monitors.borrow(), &self.screen.get());
            if let Some(area) = chosen {
                self.tell(StageEvent::Chosen(area));
            }
        }
    }

    /// Also when another window takes the mouse away.
    fn end_drag(&self) {
        match self.mode.get() {
            Mode::Choosing { from: Some(_), to } => {
                self.mode.set(Mode::Choosing { from: None, to });
                self.update();
            }
            Mode::Editing { area, drag: Some(_) } => {
                self.mode.set(Mode::Editing { area, drag: None });
                self.update();
                self.tell(StageEvent::Settled(area));
            }
            _ => {}
        }
    }

    fn key(&self, key: VIRTUAL_KEY) {
        let down = |k: VIRTUAL_KEY| {
            // SAFETY: reads the keyboard state of this thread.
            unsafe { GetKeyState(k.0.into()) < 0 }
        };
        match (self.mode.get(), key) {
            (_, VK_ESCAPE) => self.tell(StageEvent::Cancel),
            (Mode::Choosing { from: None, to }, VK_RETURN) => {
                let monitor = area::monitor_at(&self.monitors.borrow(), to.0, to.1);
                if let Some(monitor) = monitor {
                    self.tell(StageEvent::Chosen(monitor.bounds.intersect(&self.screen.get())));
                }
            }
            (Mode::Editing { drag: None, .. }, VK_RETURN) => self.tell(StageEvent::Start),
            (Mode::Editing { drag: None, .. }, VK_TAB) => self.tell(StageEvent::ToBar),
            (Mode::Editing { area, drag: None }, _) => {
                let new = adjust(area, key, down(VK_SHIFT), down(VK_CONTROL), self.screen.get());
                if new != area {
                    self.mode.set(Mode::Editing { area: new, drag: None });
                    self.update();
                    self.tell(StageEvent::Changed(new));
                    self.tell(StageEvent::Settled(new));
                }
            }
            _ => {}
        }
    }

    /// Monitors were added, removed or changed.
    fn display_changed(&self) {
        if self.options.screen.is_some() {
            return;
        }
        *self.monitors.borrow_mut() = monitors();
        let screen = virtual_screen();
        self.screen.set(screen);
        // SAFETY: plain call for the own window.
        let _ = unsafe {
            SetWindowPos(
                self.hwnd(),
                None,
                screen.x,
                screen.y,
                screen.width,
                screen.height,
                SWP_NOZORDER | SWP_NOACTIVATE,
            )
        };
        if let Mode::Editing { area, .. } = self.mode.get() {
            let area = Grab::Move.apply(area, 0, 0, screen).intersect(&screen);
            self.mode.set(Mode::Editing { area, drag: None });
            self.update();
            self.tell(StageEvent::Changed(area));
            self.tell(StageEvent::Settled(area));
        } else {
            self.update();
        }
    }

    fn cursor(&self) -> PCWSTR {
        if matches!(self.mode.get(), Mode::Choosing { .. }) {
            return IDC_CROSS;
        }
        let at = minimalad_toolkit::tray::cursor_position();
        match self.grab_at(at) {
            Some(Grab::Resize(Edges { left, top, right, bottom })) => match (left || right, top || bottom) {
                (true, false) => IDC_SIZEWE,
                (false, true) => IDC_SIZENS,
                _ if left == top => IDC_SIZENWSE,
                _ => IDC_SIZENESW,
            },
            _ => IDC_SIZEALL,
        }
    }

    fn message(&self, message: u32, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
        match message {
            WM_LBUTTONDOWN => self.mouse_down(self.point(lparam)),
            WM_MOUSEMOVE => self.mouse_moved(self.point(lparam)),
            WM_LBUTTONUP => self.mouse_up(self.point(lparam)),
            WM_CAPTURECHANGED => self.end_drag(),
            WM_RBUTTONUP if matches!(self.mode.get(), Mode::Choosing { .. }) => self.tell(StageEvent::Cancel),
            WM_KEYDOWN => self.key(VIRTUAL_KEY(wparam.0 as u16)),
            WM_CLOSE => self.tell(StageEvent::Cancel),
            WM_SETCURSOR => {
                // SAFETY: loads a shared system cursor.
                unsafe { SetCursor(LoadCursorW(None, self.cursor()).ok()) };
                return Some(LRESULT(1));
            }
            WM_ACTIVATE => {
                if wparam.0 & 0xFFFF != 0 {
                    self.tell(StageEvent::Raised);
                }
                return None;
            }
            WM_DESTROY => {
                self.parts.borrow_mut().take();
            }
            // The window spans monitors with different scales and keeps its pixels.
            WM_DPICHANGED => {}
            WM_ERASEBKGND => return Some(LRESULT(1)),
            WM_DISPLAYCHANGE => self.display_changed(),
            _ => return None,
        }
        Some(LRESULT(0))
    }
}

/// Arrow keys move the area, with Shift its lower right corner. Ctrl makes larger steps.
fn adjust(area: PixelRect, key: VIRTUAL_KEY, shift: bool, ctrl: bool, screen: PixelRect) -> PixelRect {
    let step = if ctrl { 10 } else { 1 };
    let (dx, dy) = match key {
        VK_LEFT => (-step, 0),
        VK_RIGHT => (step, 0),
        VK_UP => (0, -step),
        VK_DOWN => (0, step),
        _ => return area,
    };
    let grab = if shift {
        Grab::Resize(Edges { left: false, top: false, right: dx != 0, bottom: dy != 0 })
    } else {
        Grab::Move
    };
    grab.apply(area, dx, dy, screen)
}

unsafe extern "system" fn procedure(hwnd: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // SAFETY: the pointer owns one count until WM_NCDESTROY; another one keeps the stage alive during this call.
    unsafe {
        let pointer = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const Stage;
        if pointer.is_null() {
            return DefWindowProcW(hwnd, message, wparam, lparam);
        }
        Rc::increment_strong_count(pointer);
        let stage = Rc::from_raw(pointer);
        if message == WM_NCDESTROY {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            stage.hwnd.set(HWND::default());
            drop(Rc::from_raw(pointer));
            return DefWindowProcW(hwnd, message, wparam, lparam);
        }
        stage.message(message, wparam, lparam).unwrap_or_else(|| DefWindowProcW(hwnd, message, wparam, lparam))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_keyboard_moves_and_resizes() {
        let screen = PixelRect::new(0, 0, 1920, 1080);
        let area = PixelRect::new(100, 100, 300, 200);
        assert_eq!(adjust(area, VK_LEFT, false, false, screen), PixelRect::new(99, 100, 300, 200));
        assert_eq!(adjust(area, VK_DOWN, false, true, screen), PixelRect::new(100, 110, 300, 200));
        assert_eq!(adjust(area, VK_RIGHT, true, false, screen), PixelRect::new(100, 100, 301, 200));
        assert_eq!(adjust(area, VK_UP, true, true, screen), PixelRect::new(100, 100, 300, 190));
        assert_eq!(adjust(area, VK_HOME, false, false, screen), area);
        assert_eq!(adjust(PixelRect::new(0, 0, 64, 64), VK_LEFT, true, true, screen), PixelRect::new(0, 0, 64, 64));
    }
}
