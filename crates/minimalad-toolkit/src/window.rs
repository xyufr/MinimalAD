//! Windows: messages in, frames out.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use minimalad_renderer::gpu::Gpu;
use minimalad_renderer::layered::Layered;
use minimalad_renderer::surface::Surface;
use minimalad_renderer::{Color, Point, Rect, Scene, Size, TextEngine, pt, rect};
use minimalad_win32::wide;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Accessibility::{UiaReturnRawElementProvider, UiaRootObjectId};
use windows::Win32::UI::Controls::{MARGINS, WM_MOUSELEAVE};
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::Ime::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, PCWSTR, Result, w};

use crate::access;
use crate::executor::{WM_WAKE, Waker};
use crate::icons;
use crate::theme;
use crate::ui::{Context, Cursor, Event, Id, Key, MouseButton, Node, NodeInfo, Role, Ui};

pub use minimalad_renderer::surface::Frame;

const WM_ACTION: u32 = WM_APP + 3;
/// Asks a software window for a frame. Windows sends no WM_PAINT for layered windows outside the screen.
const WM_FRAME: u32 = WM_APP + 4;
const TIMER_WAKE: usize = 1;
const TIMER_FRAME: usize = 2;
const TIMER_SHOW: usize = 3;
/// How long showing a window may wait for the graphics device. Longer, and the window appears later by itself.
const SHOW_WAIT: Duration = Duration::from_millis(150);
/// How often a window looks whether the device is there.
const DEVICE_CHECK: Duration = Duration::from_millis(30);

pub const TITLE_BAR: f32 = 48.0;
const CAPTION_BUTTON: f32 = 46.0;

/// A page of the main window.
pub trait Page: 'static {
    /// Describes the page inside `area`. Prompts and menus may use the whole window.
    fn ui(&mut self, ui: &mut Ui<'_>, area: Rect);

    /// Background work has news. A redraw follows.
    fn wake(&mut self) {}

    /// The page came into view or left it, also with its window. Release what is only needed on screen.
    fn visible(&mut self, _visible: bool) {}

    /// The user asks for the newest state while the page is in view.
    fn refresh(&mut self) {
        self.visible(false);
        self.visible(true);
    }

    /// The window was hidden or shown again, whichever page is in view. Not called when it is minimized.
    fn window_visible(&mut self, _visible: bool) {}

    /// The user closed the window, and the program goes on in the background.
    fn window_closed(&mut self) {}

    /// Whether work is running that closing the program would lose, such as a deletion.
    fn is_busy(&self) -> bool {
        false
    }
}

/// The content of a window.
pub trait View: 'static {
    /// Describes the window. Called for each event and before each redraw.
    fn ui(&mut self, ui: &mut Ui<'_>);

    /// Background work has news. A redraw follows.
    fn wake(&mut self) {}

    /// The user closes the window. Return false to keep it; the view may hide it instead.
    fn close(&mut self, _window: &Window) -> bool {
        true
    }

    /// The window became visible or was hidden. Release what is only needed on screen.
    fn visible(&mut self, _visible: bool) {}

    fn destroyed(&mut self) {}

    /// The window lost the activation, for popups that close then.
    fn deactivated(&mut self, _window: &Window) {}

    /// Other messages, such as hotkeys and session changes.
    fn message(&mut self, _window: &Window, _message: u32, _wparam: WPARAM, _lparam: LPARAM) -> Option<LRESULT> {
        None
    }

    /// Timing of the frame that was just shown.
    fn presented(&mut self, _frame: Frame) {}
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Kind {
    /// With taskbar button, caption buttons drawn by [`Ui::caption_buttons`], and sizable borders.
    #[default]
    App,
    /// Rounded, without a taskbar button: flyouts and dialogs.
    Popup,
    /// Nothing but its pixels: overlays and the taskbar strip.
    Overlay,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Place {
    /// On the monitor of the owner, or else of the mouse.
    #[default]
    Center,
    /// Top left corner in device pixels.
    At(i32, i32),
    /// Exactly this area in device pixels.
    Exact(RECT),
}

#[derive(Clone, Debug)]
pub struct WindowOptions {
    pub title: String,
    pub kind: Kind,
    /// Of the content, in units.
    pub size: Size,
    pub min_size: Size,
    pub place: Place,
    pub resizable: bool,
    pub topmost: bool,
    /// Drawn by the CPU into a layered window with per-pixel transparency. For small windows: no graphics memory.
    pub software: bool,
    /// With `software`: an ordinary window without transparency. Windows gives it round corners and a shadow.
    pub opaque: bool,
    /// The Mica backdrop, where Windows and the user's settings allow it.
    pub backdrop: bool,
    pub no_activate: bool,
    /// The mouse goes to what is below.
    pub click_through: bool,
    /// Screenshots and recordings do not see the window.
    pub hidden_from_capture: bool,
    pub owner: Option<HWND>,
    pub show: bool,
    pub icon: Option<HICON>,
}

impl WindowOptions {
    fn is_layered(&self) -> bool {
        self.software && !self.opaque
    }
}

impl Default for WindowOptions {
    fn default() -> Self {
        Self {
            title: String::new(),
            kind: Kind::App,
            size: Size { w: 800.0, h: 600.0 },
            min_size: Size { w: 320.0, h: 200.0 },
            place: Place::Center,
            resizable: true,
            topmost: false,
            software: false,
            opaque: false,
            backdrop: false,
            no_activate: false,
            click_through: false,
            hidden_from_capture: false,
            owner: None,
            show: true,
            icon: None,
        }
    }
}

enum Target {
    Gpu(Box<Surface>),
    Software(Box<Layered>),
}

pub(crate) struct Host {
    hwnd: HWND,
    options: WindowOptions,
    view: Rc<RefCell<dyn View>>,
    context: RefCell<Context>,
    target: RefCell<Option<Target>>,
    /// What is on the screen, and a spare one to build the next.
    scenes: RefCell<(Scene, Scene)>,
    /// Colors or size changed: draw everything.
    all_dirty: Cell<bool>,
    pixels: Cell<(u32, u32)>,
    dpi: Cell<f32>,
    visible: Cell<bool>,
    backdrop: Cell<bool>,
    actions: RefCell<VecDeque<Event>>,
    waker: Waker,
    this: Weak<Host>,
    last_frame: Cell<Instant>,
    clicks: Cell<(u32, Instant, Point)>,
    high_surrogate: Cell<u16>,
    focus_told: Cell<Option<Id>>,
    failures: Cell<u32>,
    frames: Cell<u64>,
    opacity: Cell<u8>,
    cursor: Cell<Cursor>,
    tracking_leave: Cell<bool>,
    frame_asked: Cell<bool>,
    /// To be shown as soon as there is a graphics device.
    show_asked: Cell<bool>,
}

/// Names a host without sharing it: COM objects may be released on any thread, but only the thread of the window finds
/// the host behind the name.
#[derive(Clone, Copy)]
pub(crate) struct HostRef(isize);

impl HostRef {
    pub(crate) fn upgrade(self) -> Option<Rc<Host>> {
        HOSTS.with_borrow(|hosts| hosts.get(&self.0).and_then(Weak::upgrade))
    }
}

/// A handle to an open window. Dropping it does not close the window.
#[derive(Clone)]
pub struct Window(Weak<Host>, isize);

thread_local! {
    static HOSTS: RefCell<HashMap<isize, Weak<Host>>> = RefCell::default();
    static TEXT: RefCell<Weak<TextEngine>> = const { RefCell::new(Weak::new()) };
}

/// The text engine of this thread, created on first use and kept while any window needs it.
pub fn text_engine() -> Rc<TextEngine> {
    TEXT.with_borrow_mut(|slot| {
        slot.upgrade().unwrap_or_else(|| {
            let engine = TextEngine::new().expect("DirectWrite is part of Windows");
            *slot = Rc::downgrade(&engine);
            engine
        })
    })
}

/// Prepares this thread for windows. Call it once, before anything else that shows something.
pub fn initialize() {
    // SAFETY: process and thread settings without pointers.
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
    }
    theme::refresh_system_settings();
}

/// Handles messages until [`quit`].
pub fn run() -> i32 {
    let mut message = MSG::default();
    // SAFETY: `message` is valid for the whole loop.
    unsafe {
        while GetMessageW(&mut message, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
    message.wParam.0 as i32
}

pub fn quit(code: i32) {
    // SAFETY: only posts a message.
    unsafe { PostQuitMessage(code) };
}

fn class() -> PCWSTR {
    const NAME: PCWSTR = w!("MinimalAD.Window");
    thread_local!(static REGISTERED: Cell<bool> = const { Cell::new(false) });
    if !REGISTERED.replace(true) {
        // SAFETY: the class has a static name and no brush, because every pixel is drawn.
        unsafe {
            let instance = GetModuleHandleW(None).unwrap_or_default();
            let class = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                style: CS_DBLCLKS,
                lpfnWndProc: Some(procedure),
                hInstance: instance.into(),
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                hIcon: LoadIconW(Some(instance.into()), PCWSTR(1 as _)).unwrap_or_default(),
                lpszClassName: NAME,
                ..Default::default()
            };
            RegisterClassExW(&class);
        }
    }
    NAME
}

/// Work area of a monitor and its DPI, in device pixels.
pub fn monitor_at(point: (i32, i32)) -> (RECT, RECT, f32) {
    // SAFETY: the monitor always exists because of DEFAULTTONEAREST.
    unsafe { monitor_info(MonitorFromPoint(POINT { x: point.0, y: point.1 }, MONITOR_DEFAULTTONEAREST)) }
}

fn monitor_info(monitor: HMONITOR) -> (RECT, RECT, f32) {
    let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    let (mut x, mut y) = (96, 96);
    // SAFETY: all out pointers are valid.
    unsafe {
        let _ = GetMonitorInfoW(monitor, &mut info);
        let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut x, &mut y);
    }
    (info.rcMonitor, info.rcWork, forced_dpi().unwrap_or(x as f32))
}

/// Draws as if the monitor had this DPI, to check other scales on one PC.
pub const DPI_VARIABLE: &str = "MINIMALAD_DPI";

fn forced_dpi() -> Option<f32> {
    static FORCED: std::sync::OnceLock<Option<f32>> = std::sync::OnceLock::new();
    *FORCED.get_or_init(|| {
        let dpi = std::env::var(DPI_VARIABLE).ok()?.parse::<f32>().ok()?;
        (72.0..=480.0).contains(&dpi).then_some(dpi)
    })
}

impl Window {
    pub fn open<V: View>(options: WindowOptions, view: Rc<RefCell<V>>) -> Result<Window> {
        let view: Rc<RefCell<dyn View>> = view;
        let resizable = options.resizable && options.kind == Kind::App;
        let style = match options.kind {
            // Without WS_SYSMENU, or Windows would draw its own caption buttons below ours.
            Kind::App if resizable => WS_CAPTION | WS_THICKFRAME | WS_MINIMIZEBOX | WS_MAXIMIZEBOX,
            Kind::App => WS_CAPTION | WS_MINIMIZEBOX,
            Kind::Popup | Kind::Overlay => WS_POPUP,
        };
        let mut extended = WINDOW_EX_STYLE(0);
        if options.kind != Kind::App {
            extended |= WS_EX_TOOLWINDOW;
        }
        if options.topmost {
            extended |= WS_EX_TOPMOST;
        }
        if options.no_activate {
            extended |= WS_EX_NOACTIVATE;
        }
        if options.is_layered() {
            extended |= WS_EX_LAYERED;
        } else if !options.software {
            extended |= WS_EX_NOREDIRECTIONBITMAP;
        }
        if options.click_through {
            extended |= WS_EX_TRANSPARENT | WS_EX_LAYERED;
        }
        let title = wide(&options.title);

        let anchor = match (options.place, options.owner) {
            (Place::At(x, y), _) => (x, y),
            (Place::Exact(r), _) => (r.left, r.top),
            (Place::Center, Some(owner)) => {
                let mut r = RECT::default();
                // SAFETY: `r` is a valid out pointer.
                let _ = unsafe { GetWindowRect(owner, &mut r) };
                ((r.left + r.right) / 2, (r.top + r.bottom) / 2)
            }
            (Place::Center, None) => crate::tray::cursor_position(),
        };
        let (_, work, dpi) = monitor_at(anchor);
        let bounds = if let Place::Exact(r) = options.place {
            r
        } else {
            let scale = dpi / 96.0;
            let (mut w, mut h) = ((options.size.w * scale).round() as i32, (options.size.h * scale).round() as i32);
            if options.kind == Kind::App {
                let mut frame = RECT::default();
                // SAFETY: `frame` is a valid in and out pointer.
                let _ = unsafe { AdjustWindowRectExForDpi(&mut frame, style, false, extended, dpi as u32) };
                w += frame.right - frame.left;
                h += frame.bottom;
                (w, h) = (w.min(work.right - work.left), h.min(work.bottom - work.top));
            }
            let (x, y) = match options.place {
                Place::At(x, y) => (x, y),
                _ => {
                    let (cx, cy) = if options.owner.is_some() {
                        anchor
                    } else {
                        ((work.left + work.right) / 2, (work.top + work.bottom) / 2)
                    };
                    (
                        (cx - w / 2).clamp(work.left, (work.right - w).max(work.left)),
                        (cy - h / 2).clamp(work.top, (work.bottom - h).max(work.top)),
                    )
                }
            };
            RECT { left: x, top: y, right: x + w, bottom: y + h }
        };

        // SAFETY: the class is registered; the host is attached below, before the first message that needs it.
        let hwnd = unsafe {
            CreateWindowExW(
                extended,
                class(),
                PCWSTR(title.as_ptr()),
                style,
                bounds.left,
                bounds.top,
                bounds.right - bounds.left,
                bounds.bottom - bounds.top,
                options.owner,
                None,
                Some(GetModuleHandleW(None)?.into()),
                None,
            )?
        };
        let waker = Waker::new(hwnd);
        let now = Instant::now();
        // SAFETY: the window was just created.
        let dpi = forced_dpi().unwrap_or(unsafe { GetDpiForWindow(hwnd) } as f32);
        let host = Rc::new_cyclic(|this| Host {
            hwnd,
            context: RefCell::new(Context::new(waker.clone(), text_engine())),
            view,
            target: RefCell::new(None),
            scenes: RefCell::default(),
            all_dirty: Cell::new(true),
            pixels: Cell::new((0, 0)),
            dpi: Cell::new(dpi),
            visible: Cell::new(false),
            backdrop: Cell::new(false),
            actions: RefCell::default(),
            waker,
            this: this.clone(),
            last_frame: Cell::new(now),
            clicks: Cell::new((0, now, Point::default())),
            high_surrogate: Cell::new(0),
            focus_told: Cell::new(None),
            failures: Cell::new(0),
            frames: Cell::new(0),
            opacity: Cell::new(255),
            cursor: Cell::new(Cursor::Arrow),
            tracking_leave: Cell::new(false),
            frame_asked: Cell::new(false),
            show_asked: Cell::new(false),
            options,
        });
        let window = Window(Rc::downgrade(&host), hwnd.0 as isize);
        host.context.borrow_mut().window = hwnd.0 as isize;
        HOSTS.with_borrow_mut(|hosts| hosts.insert(hwnd.0 as isize, Rc::downgrade(&host)));
        host.measure();
        host.apply_look();
        let options = host.options.clone();
        // SAFETY: the pointer keeps one count of the host until WM_NCDESTROY.
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, Rc::into_raw(host) as isize);
            if let Some(icon) = options.icon {
                SendMessageW(hwnd, WM_SETICON, Some(WPARAM(ICON_BIG as usize)), Some(LPARAM(icon.0 as isize)));
                SendMessageW(hwnd, WM_SETICON, Some(WPARAM(ICON_SMALL as usize)), Some(LPARAM(icon.0 as isize)));
            }
            if options.hidden_from_capture {
                let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
            }
            // The first WM_NCCALCSIZE came before the host was attached.
            let _ = SetWindowPos(
                hwnd,
                None,
                0,
                0,
                0,
                0,
                SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
        if options.show {
            window.show();
        }
        Ok(window)
    }

    fn host(&self) -> Option<Rc<Host>> {
        self.0.upgrade()
    }

    pub fn hwnd(&self) -> HWND {
        HWND(self.1 as _)
    }

    pub fn is_open(&self) -> bool {
        self.0.strong_count() > 0
    }

    pub fn is_visible(&self) -> bool {
        self.host().is_some_and(|h| h.visible.get())
    }

    pub fn is_minimized(&self) -> bool {
        // SAFETY: reads the state of the window.
        self.host().is_some_and(|h| unsafe { IsIconic(h.hwnd) }.as_bool())
    }

    /// Shows the window and, unless it asked not to, brings it to the front. While the graphics driver is still
    /// loading, that happens later: this thread has to go on answering Windows.
    pub fn show(&self) {
        let Some(host) = self.host() else { return };
        if host.lacks_device() && !Gpu::wait_until_ready(SHOW_WAIT) {
            host.show_asked.set(true);
            host.start_timer(TIMER_SHOW, DEVICE_CHECK);
            return;
        }
        host.show_asked.set(false);
        host.set_visible(true);
        // The first picture is ready before the window appears, so nothing flashes.
        host.paint();
        let ordinary = host.options.software && host.options.opaque;
        if ordinary {
            // Windows only accepts pixels for a visible window, so it stays unseen until they are there.
            host.set_cloaked(true);
        }
        // SAFETY: the window exists.
        unsafe {
            if host.options.no_activate {
                let _ = ShowWindow(host.hwnd, SW_SHOWNOACTIVATE);
            } else {
                let command = if IsIconic(host.hwnd).as_bool() { SW_RESTORE } else { SW_SHOW };
                let _ = ShowWindow(host.hwnd, command);
                let _ = SetForegroundWindow(host.hwnd);
            }
            if ordinary {
                let _ = InvalidateRect(Some(host.hwnd), None, false);
                let _ = UpdateWindow(host.hwnd);
                host.set_cloaked(false);
            }
        }
    }

    /// Hides the window and frees its graphics memory.
    pub fn hide(&self) {
        let Some(host) = self.host() else { return };
        host.show_asked.set(false);
        // SAFETY: the window exists.
        let _ = unsafe { ShowWindow(host.hwnd, SW_HIDE) };
        host.set_visible(false);
    }

    /// Destroys the window without asking the view.
    pub fn close(&self) {
        if self.is_open() {
            // SAFETY: the window exists and belongs to this thread.
            let _ = unsafe { DestroyWindow(self.hwnd()) };
        }
    }

    /// Something the view shows has changed.
    pub fn refresh(&self) {
        if let Some(host) = self.host() {
            host.invalidate();
        }
    }

    /// Theme, language or font changed: every pixel and the frame.
    pub fn restyle(&self) {
        if let Some(host) = self.host() {
            host.apply_look();
            host.all_dirty.set(true);
            host.invalidate();
        }
    }

    pub fn waker(&self) -> Waker {
        self.host().map_or_else(|| Waker::new(self.hwnd()), |h| h.waker.clone())
    }

    pub fn set_title(&self, title: &str) {
        let title = wide(title);
        // SAFETY: the string is null-terminated.
        let _ = unsafe { SetWindowTextW(self.hwnd(), PCWSTR(title.as_ptr())) };
    }

    pub fn minimize(&self) {
        // SAFETY: a window that is gone only makes the call fail.
        let _ = unsafe { ShowWindow(self.hwnd(), SW_MINIMIZE) };
    }

    /// Area on the screen in device pixels.
    pub fn bounds(&self) -> RECT {
        let mut r = RECT::default();
        // SAFETY: `r` is a valid out pointer.
        let _ = unsafe { GetWindowRect(self.hwnd(), &mut r) };
        r
    }

    /// Moves without activating. Device pixels.
    pub fn set_bounds(&self, r: RECT) {
        // SAFETY: plain call.
        let _ = unsafe {
            SetWindowPos(
                self.hwnd(),
                None,
                r.left,
                r.top,
                r.right - r.left,
                r.bottom - r.top,
                SWP_NOZORDER | SWP_NOACTIVATE,
            )
        };
    }

    pub fn move_to(&self, x: i32, y: i32) {
        // SAFETY: plain call.
        let _ = unsafe { SetWindowPos(self.hwnd(), None, x, y, 0, 0, SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOSIZE) };
    }

    pub fn set_topmost(&self, topmost: bool) {
        let after = if topmost { HWND_TOPMOST } else { HWND_NOTOPMOST };
        // SAFETY: plain call.
        let _ = unsafe { SetWindowPos(self.hwnd(), Some(after), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE) };
    }

    /// Of the whole window; only for software windows.
    pub fn set_opacity(&self, opacity: u8) {
        if let Some(host) = self.host() {
            host.opacity.set(opacity);
            host.all_dirty.set(true);
            host.invalidate();
        }
    }

    pub fn set_click_through(&self, on: bool) {
        // SAFETY: changes style bits of an own window.
        unsafe {
            let style = GetWindowLongPtrW(self.hwnd(), GWL_EXSTYLE);
            let bit = WS_EX_TRANSPARENT.0 as isize;
            SetWindowLongPtrW(self.hwnd(), GWL_EXSTYLE, if on { style | bit } else { style & !bit });
        }
    }

    /// Device pixels per unit.
    pub fn scale(&self) -> f32 {
        self.host().map_or(1.0, |h| h.scale())
    }

    /// Lets the user drag the window as if by its title bar. For the event pass of a mouse press.
    pub fn begin_drag(&self) {
        let hwnd = self.hwnd();
        crate::defer(move || {
            // SAFETY: the usual way to hand the mouse over to the window manager.
            unsafe {
                let _ = ReleaseCapture();
                SendMessageW(hwnd, WM_NCLBUTTONDOWN, Some(WPARAM(HTCAPTION as usize)), Some(LPARAM(0)));
            }
        });
    }

    /// Whether the window is drawn by the graphics card.
    pub fn is_hardware_drawn(&self) -> bool {
        self.host().is_some_and(|h| matches!(&*h.target.borrow(), Some(Target::Gpu(s)) if s.is_hardware()))
    }

    /// Frames shown since the window opened.
    pub fn frame_count(&self) -> u64 {
        self.host().map_or(0, |h| h.frames.get())
    }

    /// The last picture, drawn again by the CPU: premultiplied BGRA and its size. For tests and documentation.
    pub fn snapshot(&self) -> Option<(Vec<u8>, i32, i32)> {
        let host = self.host()?;
        let (w, h) = host.pixels.get();
        let mut layered = Layered::new((w as i32, h as i32), text_engine()).ok()?;
        let clear = if host.options.is_layered() { Color::TRANSPARENT } else { theme::palette().background };
        layered.draw(&host.scenes.borrow().0, host.dpi.get(), clear).ok()?;
        Some((layered.pixels().to_vec(), w as i32, h as i32))
    }

    /// What the window currently offers to screen readers. Tests find buttons by their names in it.
    pub fn nodes(&self) -> Rc<Vec<Node>> {
        self.host().map(|h| h.nodes()).unwrap_or_default()
    }
}

impl Host {
    pub(crate) fn hwnd(&self) -> HWND {
        self.hwnd
    }

    pub(crate) fn scale(&self) -> f32 {
        self.dpi.get() / 96.0
    }

    pub(crate) fn client_area(&self) -> Rect {
        let size = self.size();
        rect(0.0, 0.0, size.w, size.h)
    }

    pub(crate) fn nodes(&self) -> Rc<Vec<Node>> {
        self.context.try_borrow().map(|c| c.last_nodes.clone()).unwrap_or_default()
    }

    pub(crate) fn focus(&self) -> Option<Id> {
        self.context.try_borrow().ok()?.focus
    }

    pub(crate) fn set_focus(&self, id: Id) {
        if let Ok(mut context) = self.context.try_borrow_mut() {
            context.focus = Some(id);
            context.reveal_focus = true;
        }
        self.invalidate();
    }

    /// Runs the event after the current message.
    pub(crate) fn post(&self, event: Event) {
        self.actions.borrow_mut().push_back(event);
        // SAFETY: the window exists.
        let _ = unsafe { PostMessageW(Some(self.hwnd), WM_ACTION, WPARAM(0), LPARAM(0)) };
    }

    fn size(&self) -> Size {
        let (w, h) = self.pixels.get();
        Size { w: w as f32 / self.scale(), h: h as f32 / self.scale() }
    }

    fn reference(&self) -> HostRef {
        HostRef(self.hwnd.0 as isize)
    }

    fn handle(&self) -> Window {
        Window(self.this.clone(), self.hwnd.0 as isize)
    }

    fn invalidate(&self) {
        if !self.visible.get() {
            return;
        }
        // SAFETY: the window exists.
        unsafe {
            if !self.options.is_layered() {
                let _ = InvalidateRect(Some(self.hwnd), None, false);
            } else if !self.frame_asked.replace(true) {
                let _ = PostMessageW(Some(self.hwnd), WM_FRAME, WPARAM(0), LPARAM(0));
            }
        }
    }

    fn measure(&self) {
        let mut r = RECT::default();
        // SAFETY: `r` is a valid out pointer.
        let _ = unsafe { GetClientRect(self.hwnd, &mut r) };
        self.pixels.set((r.right.max(0) as u32, r.bottom.max(0) as u32));
    }

    fn set_visible(&self, visible: bool) {
        if self.visible.replace(visible) == visible {
            return;
        }
        if let Ok(mut view) = self.view.try_borrow_mut() {
            view.visible(visible);
        }
        if !visible {
            *self.target.borrow_mut() = None;
            *self.scenes.borrow_mut() = Default::default();
            if let Ok(mut context) = self.context.try_borrow_mut() {
                context.menu = None;
                context.mouse = None;
                context.last_nodes = Rc::default();
                context.text.trim();
            }
            // SAFETY: the timers belong to this window.
            unsafe {
                let _ = KillTimer(Some(self.hwnd), TIMER_WAKE);
                let _ = KillTimer(Some(self.hwnd), TIMER_FRAME);
            }
        }
        self.all_dirty.set(true);
    }

    fn set_cloaked(&self, cloaked: bool) {
        let value = BOOL::from(cloaked);
        // SAFETY: the value has the type and size this attribute asks for.
        let _ = unsafe { DwmSetWindowAttribute(self.hwnd, DWMWA_CLOAK, (&raw const value).cast(), 4) };
    }

    /// Dark frame, rounded corners and backdrop according to the theme.
    fn apply_look(&self) {
        let dark = BOOL::from(theme::palette().dark);
        let wants_backdrop = self.options.backdrop && theme::transparency_enabled();
        let backdrop = if wants_backdrop { DWMSBT_MAINWINDOW } else { DWMSBT_NONE };
        let corners = match self.options.kind {
            Kind::Overlay => DWMWCP_DONOTROUND,
            _ => DWMWCP_ROUND,
        };
        let mut accepted = false;
        // SAFETY: each value has the type and size its attribute asks for. Older versions refuse unknown ones.
        unsafe {
            let set = |attribute: DWMWINDOWATTRIBUTE, value: *const core::ffi::c_void| {
                DwmSetWindowAttribute(self.hwnd, attribute, value, 4).is_ok()
            };
            set(DWMWA_USE_IMMERSIVE_DARK_MODE, (&raw const dark).cast());
            if self.options.is_layered() {
                return;
            }
            set(DWMWA_WINDOW_CORNER_PREFERENCE, (&raw const corners).cast());
            if self.options.backdrop {
                accepted = set(DWMWA_SYSTEMBACKDROP_TYPE, (&raw const backdrop).cast()) && wants_backdrop;
                let sheet = if accepted { -1 } else { 0 };
                let margins = MARGINS {
                    cxLeftWidth: sheet,
                    cxRightWidth: sheet,
                    cyTopHeight: if accepted { -1 } else { 1 },
                    cyBottomHeight: sheet,
                };
                let _ = DwmExtendFrameIntoClientArea(self.hwnd, &margins);
            }
        }
        self.backdrop.set(accepted);
    }

    /// One call of the view. Returns the event if nothing used it.
    fn pass(&self, event: Event) -> Option<Event> {
        let (Ok(mut view), Ok(mut context)) = (self.view.try_borrow_mut(), self.context.try_borrow_mut()) else {
            // A modal loop runs inside the view. The frame is drawn when it returns.
            return None;
        };
        let context = &mut *context;
        let mut scenes = self.scenes.borrow_mut();
        let scene = &mut scenes.1;
        scene.clear();
        context.begin(event);
        let size = self.size();
        let mut ui = Ui::new(scene, context, size, self.scale());
        ui.see_through = self.backdrop.get();
        view.ui(&mut ui);
        ui.show_menu();
        ui.show_tooltip();
        let rest = std::mem::take(&mut context.event);
        let kept = match &rest {
            // `end` looks at these.
            Event::MouseDown { .. } | Event::MouseUp { .. } => rest.clone(),
            _ => Event::None,
        };
        context.event = kept;
        context.mouse_trail.clear();
        context.end();
        self.cursor.set(context.cursor);
        (rest != Event::None).then_some(rest)
    }

    fn dispatch(&self, event: Event) -> Option<Event> {
        let rest = self.pass(event);
        self.invalidate();
        rest
    }

    fn lacks_device(&self) -> bool {
        !self.options.software && self.target.borrow().is_none()
    }

    fn paint(&self) {
        if !self.visible.get() || self.pixels.get().0 == 0 {
            return;
        }
        if self.lacks_device() && !Gpu::is_ready() {
            // The old device was lost. The picture stays as it is until there is a new one.
            self.start_timer(TIMER_FRAME, DEVICE_CHECK);
            return;
        }
        let begun = Instant::now();
        if self.view.try_borrow_mut().is_err() || self.context.try_borrow_mut().is_err() {
            return;
        }
        self.pass(Event::None);
        let (animating, wake_after, caret, focus) = {
            let mut context = self.context.borrow_mut();
            context.mouse_moved = false;
            (context.animating, context.wake_after, context.caret, context.focus)
        };
        let mut shown = None;
        {
            let mut scenes = self.scenes.borrow_mut();
            let (current, next) = &mut *scenes;
            let changed = if self.all_dirty.replace(false) { Rect::EVERYTHING } else { next.changed_since(current) };
            if !changed.is_empty() {
                match self.draw(next, changed) {
                    Ok(frame) => {
                        self.failures.set(0);
                        self.frames.set(self.frames.get() + 1);
                        shown = Some(frame);
                    }
                    Err(_) => {
                        // The graphics device is gone, for example after a driver update. Start over.
                        *self.target.borrow_mut() = None;
                        self.all_dirty.set(true);
                        self.failures.set(self.failures.get() + 1);
                        if self.failures.get() <= 5 {
                            self.start_timer(TIMER_FRAME, Duration::from_millis(100));
                        }
                    }
                }
            }
            std::mem::swap(current, next);
        }
        if let (Some(frame), Ok(mut view)) = (shown, self.view.try_borrow_mut()) {
            view.presented(frame);
        }
        if animating {
            // Presenting waits for the display. When it does not, because the window is covered, a timer sets the pace.
            if begun.elapsed() > Duration::from_millis(4) && !self.options.software {
                self.invalidate();
            } else {
                self.start_timer(TIMER_FRAME, Duration::from_millis(15));
            }
        }
        match wake_after {
            Some(delay) => self.start_timer(TIMER_WAKE, delay),
            // SAFETY: the timer belongs to this window.
            None => unsafe {
                let _ = KillTimer(Some(self.hwnd), TIMER_WAKE);
            },
        }
        if let Some(caret) = caret {
            self.place_input_method(caret);
        }
        if self.focus_told.replace(focus) != focus
            && let Some(id) = focus
        {
            access::focus_changed(self.reference(), id);
        }
        self.last_frame.set(begun);
    }

    fn start_timer(&self, id: usize, after: Duration) {
        // SAFETY: a timer of this window without a callback.
        unsafe { SetTimer(Some(self.hwnd), id, (after.as_millis() as u32).max(10), None) };
    }

    fn draw(&self, scene: &Scene, changed: Rect) -> Result<Frame> {
        let mut target = self.target.borrow_mut();
        let (pixels, dpi) = (self.pixels.get(), self.dpi.get());
        if target.is_none() {
            *target = Some(if self.options.software {
                Target::Software(Box::new(Layered::new((pixels.0 as i32, pixels.1 as i32), text_engine())?))
            } else {
                let see_through = self.options.kind != Kind::Overlay || self.options.click_through;
                Target::Gpu(Box::new(Surface::new(self.hwnd, pixels, dpi, see_through, text_engine())?))
            });
        }
        match target.as_mut() {
            Some(Target::Gpu(surface)) => {
                surface.resize(pixels, dpi)?;
                let background = theme::palette().background;
                // The tint keeps text readable on any wallpaper and the sunny theme warm.
                let clear = if self.backdrop.get() { background.fade(0.72) } else { background };
                surface.render(scene, changed, clear, true)
            }
            Some(Target::Software(layered)) => {
                let begun = Instant::now();
                let size = (pixels.0.max(1) as i32, pixels.1.max(1) as i32);
                if layered.size() != size {
                    **layered = Layered::new(size, text_engine())?;
                }
                let is_layered = self.options.is_layered();
                layered.draw(scene, dpi, if is_layered { Color::TRANSPARENT } else { theme::palette().background })?;
                let render = begun.elapsed();
                if is_layered {
                    layered.show(self.hwnd, None, self.opacity.get())?;
                } else {
                    layered.copy_to(self.hwnd)?;
                }
                Ok(Frame { render, total: begun.elapsed(), share: 1.0 })
            }
            None => Ok(Frame::default()),
        }
    }

    /// The candidate list of Chinese and other input methods appears at the caret.
    fn place_input_method(&self, caret: Rect) {
        let scale = self.scale();
        let at = POINT { x: (caret.x * scale) as i32, y: (caret.y * scale) as i32 };
        let form = COMPOSITIONFORM { dwStyle: CFS_POINT, ptCurrentPos: at, ..Default::default() };
        // SAFETY: the context is released after use.
        unsafe {
            let context = ImmGetContext(self.hwnd);
            if !context.is_invalid() {
                let _ = ImmSetCompositionWindow(context, &form);
                let _ = ImmReleaseContext(self.hwnd, context);
            }
        }
    }

    fn point(&self, lparam: LPARAM) -> Point {
        let (x, y) = (lparam.0 as i16, (lparam.0 >> 16) as i16);
        pt(f32::from(x) / self.scale(), f32::from(y) / self.scale())
    }

    fn mouse_moved(&self, to: Option<Point>) {
        let Ok(mut context) = self.context.try_borrow_mut() else {
            return;
        };
        let from = std::mem::replace(&mut context.mouse, to);
        if from == to {
            return;
        }
        context.mouse_moved = true;
        if let Some(to) = to.filter(|_| context.left_down) {
            context.mouse_trail.push(to);
        }
        let hit = |p: Option<Point>| {
            let p = p?;
            context.last_nodes.iter().rposition(|n| n.rect.contains(p))
        };
        let tracked = |p: Option<Point>| p.is_some_and(|p| context.tracked.iter().any(|r| r.contains(p)));
        let redraw = context.left_down
            || context.menu.is_some()
            || context.tooltip.is_some()
            || hit(from) != hit(to)
            || tracked(from)
            || tracked(to);
        drop(context);
        if redraw {
            self.invalidate();
        }
        if to.is_some() && !self.tracking_leave.replace(true) {
            let mut track = TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: self.hwnd,
                dwHoverTime: 0,
            };
            // SAFETY: the structure lives during the call.
            let _ = unsafe { TrackMouseEvent(&mut track) };
        }
    }

    fn mouse_down(&self, button: MouseButton, at: Point) {
        self.mouse_moved(Some(at));
        let (count, when, place) = self.clicks.get();
        // SAFETY: reads a system value.
        let within = Duration::from_millis(unsafe { GetDoubleClickTime() }.into());
        let near = (place.x - at.x).abs() < 4.0 && (place.y - at.y).abs() < 4.0;
        let count = if when.elapsed() < within && near && button == MouseButton::Left { count % 3 + 1 } else { 1 };
        self.clicks.set((count, Instant::now(), at));
        if button == MouseButton::Left {
            // SAFETY: released on button up; Windows releases it when the window goes away.
            unsafe { SetCapture(self.hwnd) };
        }
        self.dispatch(Event::MouseDown { button, clicks: count });
    }

    fn mouse_up(&self, button: MouseButton, at: Point) {
        self.mouse_moved(Some(at));
        self.dispatch(Event::MouseUp { button });
        if button == MouseButton::Left {
            // SAFETY: plain call.
            let _ = unsafe { ReleaseCapture() };
        }
    }

    fn key(&self, code: u16) -> bool {
        let down = |k: VIRTUAL_KEY| {
            // SAFETY: reads the keyboard state of this thread.
            unsafe { GetKeyState(k.0.into()) < 0 }
        };
        let key = Key { code, ctrl: down(VK_CONTROL), shift: down(VK_SHIFT), alt: down(VK_MENU) };
        if self.dispatch(Event::Key(key)).is_none() {
            return true;
        }
        let Ok(mut context) = self.context.try_borrow_mut() else {
            return false;
        };
        let moved = match VIRTUAL_KEY(code) {
            VK_TAB if !key.ctrl && !key.alt => context.move_focus(!key.shift, false),
            VK_DOWN | VK_RIGHT if !key.ctrl && !key.alt => context.move_focus(true, true),
            VK_UP | VK_LEFT if !key.ctrl && !key.alt => context.move_focus(false, true),
            _ => false,
        };
        drop(context);
        moved
    }

    fn character(&self, unit: u16) {
        let c = match unit {
            0xD800..=0xDBFF => {
                self.high_surrogate.set(unit);
                return;
            }
            0xDC00..=0xDFFF => char::decode_utf16([self.high_surrogate.take(), unit]).next().and_then(|c| c.ok()),
            _ => char::from_u32(unit.into()),
        };
        if let Some(c) = c.filter(|c| !c.is_control()) {
            self.dispatch(Event::Char(c));
        }
    }

    fn hit_test(&self, lparam: LPARAM) -> u32 {
        let mut at = POINT { x: (lparam.0 as i16).into(), y: ((lparam.0 >> 16) as i16).into() };
        // SAFETY: `at` is a valid in and out pointer.
        unsafe {
            let _ = ScreenToClient(self.hwnd, &mut at);
        }
        let p = pt(at.x as f32 / self.scale(), at.y as f32 / self.scale());
        // SAFETY: reads the state of the window.
        let maximized = unsafe { IsZoomed(self.hwnd) }.as_bool();
        if self.options.kind == Kind::App && self.options.resizable && !maximized && p.y < 5.0 && p.y >= 0.0 {
            return if p.x < 8.0 {
                HTTOPLEFT
            } else if p.x > self.size().w - 8.0 {
                HTTOPRIGHT
            } else {
                HTTOP
            };
        }
        let Ok(context) = self.context.try_borrow() else {
            return HTCLIENT;
        };
        if context.menu.is_none() && context.modal.is_none() {
            for (area, code) in context.caption.iter().zip([HTMINBUTTON, HTMAXBUTTON, HTCLOSE]) {
                if area.contains(p) {
                    return code;
                }
            }
        }
        let free = context.menu.is_none()
            && context.drag_areas.iter().any(|r| r.contains(p))
            && !context.last_nodes.iter().any(|n| n.role != Role::Text && n.rect.contains(p));
        if free { HTCAPTION } else { HTCLIENT }
    }

    /// Caption buttons are outside the client area for Windows, which is what makes the snap layouts appear.
    fn set_caption(&self, hot: Option<usize>, down: Option<usize>) {
        if let Ok(mut context) = self.context.try_borrow_mut() {
            if context.caption_hot == hot && context.caption_down == down {
                return;
            }
            context.caption_hot = hot;
            context.caption_down = down;
        }
        self.invalidate();
    }

    fn caption_command(&self, index: usize) {
        // SAFETY: plain calls on the own window.
        unsafe {
            let command = match index {
                0 => SC_MINIMIZE,
                1 if IsZoomed(self.hwnd).as_bool() => SC_RESTORE,
                1 => SC_MAXIMIZE,
                _ => SC_CLOSE,
            };
            let _ = PostMessageW(Some(self.hwnd), WM_SYSCOMMAND, WPARAM(command as usize), LPARAM(0));
        }
    }

    fn message(&self, message: u32, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
        let zero = Some(LRESULT(0));
        match message {
            WM_PAINT => {
                // SAFETY: the usual pair; drawing happens through the swap chain.
                unsafe {
                    let mut paint = PAINTSTRUCT::default();
                    BeginPaint(self.hwnd, &mut paint);
                    let _ = EndPaint(self.hwnd, &paint);
                }
                // Windows lost what was there, for example while the window was hidden. A swap chain keeps its picture.
                if !self.options.is_layered()
                    && let Some(Target::Software(picture)) = &*self.target.borrow()
                {
                    let _ = picture.copy_to(self.hwnd);
                }
                self.paint();
                return zero;
            }
            WM_FRAME => {
                self.frame_asked.set(false);
                self.paint();
                return zero;
            }
            WM_ERASEBKGND => return Some(LRESULT(1)),
            WM_NCCALCSIZE if wparam.0 != 0 && self.options.kind == Kind::App => {
                // Borders stay with Windows, the caption becomes ours.
                // SAFETY: with a nonzero wparam, lparam points to this structure.
                unsafe {
                    let parameters = &mut *(lparam.0 as *mut NCCALCSIZE_PARAMS);
                    let top = parameters.rgrc[0].top;
                    DefWindowProcW(self.hwnd, message, wparam, lparam);
                    let parameters = &mut *(lparam.0 as *mut NCCALCSIZE_PARAMS);
                    let mut placement =
                        WINDOWPLACEMENT { length: size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
                    let _ = GetWindowPlacement(self.hwnd, &mut placement);
                    let hidden = if IsZoomed(self.hwnd).as_bool() {
                        // A maximized window reaches over the edges of the screen by its border.
                        let dpi = self.dpi.get() as u32;
                        GetSystemMetricsForDpi(SM_CYSIZEFRAME, dpi) + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi)
                    } else {
                        0
                    };
                    parameters.rgrc[0].top = top + hidden;
                }
                return zero;
            }
            WM_NCHITTEST if self.options.kind != Kind::Overlay || !self.options.click_through => {
                // SAFETY: forwards the arguments of this message.
                let default = unsafe { DefWindowProcW(self.hwnd, message, wparam, lparam) };
                if default.0 as u32 == HTCLIENT || default.0 as u32 == HTCAPTION {
                    return Some(LRESULT(self.hit_test(lparam) as isize));
                }
                return Some(default);
            }
            WM_NCMOUSEMOVE => {
                let hot = caption_index(wparam);
                let down = self.context.try_borrow().ok().and_then(|c| c.caption_down).filter(|d| Some(*d) == hot);
                self.set_caption(hot, down);
                self.mouse_moved(None);
                let mut track = TRACKMOUSEEVENT {
                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE | TME_NONCLIENT,
                    hwndTrack: self.hwnd,
                    dwHoverTime: 0,
                };
                // SAFETY: the structure lives during the call.
                let _ = unsafe { TrackMouseEvent(&mut track) };
            }
            WM_NCMOUSELEAVE => self.set_caption(None, None),
            WM_NCLBUTTONDOWN if caption_index(wparam).is_some() => {
                self.set_caption(caption_index(wparam), caption_index(wparam));
                return zero;
            }
            WM_NCLBUTTONUP if caption_index(wparam).is_some() => {
                let index = caption_index(wparam);
                let down = self.context.try_borrow().ok().and_then(|c| c.caption_down);
                self.set_caption(index, None);
                if let Some(index) = index.filter(|_| index == down) {
                    self.caption_command(index);
                }
                return zero;
            }
            WM_SIZE => {
                self.measure();
                self.all_dirty.set(true);
                if wparam.0 as u32 == SIZE_MINIMIZED {
                    self.set_visible(false);
                } else {
                    // SAFETY: reads the state of the window.
                    let (maximized, visible) =
                        unsafe { (IsZoomed(self.hwnd).as_bool(), IsWindowVisible(self.hwnd).as_bool()) };
                    if let Ok(mut context) = self.context.try_borrow_mut() {
                        context.maximized = maximized;
                    }
                    if visible {
                        self.set_visible(true);
                    }
                    // At once, so that the content follows the border.
                    self.paint();
                }
                return zero;
            }
            WM_SHOWWINDOW if wparam.0 == 0 => self.set_visible(false),
            WM_GETMINMAXINFO if self.options.kind == Kind::App => {
                let scale = self.scale();
                let mut frame = RECT::default();
                // SAFETY: lparam points to this structure; `frame` is a valid in and out pointer.
                unsafe {
                    let style = WS_CAPTION | WS_THICKFRAME;
                    let _ =
                        AdjustWindowRectExForDpi(&mut frame, style, false, WINDOW_EX_STYLE(0), self.dpi.get() as u32);
                    let info = &mut *(lparam.0 as *mut MINMAXINFO);
                    info.ptMinTrackSize.x = (self.options.min_size.w * scale) as i32 + frame.right - frame.left;
                    info.ptMinTrackSize.y = (self.options.min_size.h * scale) as i32 + frame.bottom;
                }
                return zero;
            }
            WM_DPICHANGED => {
                self.dpi.set(forced_dpi().unwrap_or((wparam.0 & 0xFFFF) as f32));
                self.all_dirty.set(true);
                // SAFETY: lparam points to the rectangle Windows suggests.
                let r = unsafe { *(lparam.0 as *const RECT) };
                self.handle().set_bounds(r);
                self.invalidate();
                return zero;
            }
            WM_ACTIVATE => {
                let active = wparam.0 & 0xFFFF != 0;
                if let Ok(mut context) = self.context.try_borrow_mut() {
                    context.window_active = active;
                    if !active {
                        context.menu = None;
                    }
                }
                self.invalidate();
                if !active && let Ok(mut view) = self.view.try_borrow_mut() {
                    view.deactivated(&self.handle());
                }
            }
            WM_MOUSEACTIVATE if self.options.no_activate => {
                return Some(LRESULT(MA_NOACTIVATE as isize));
            }
            WM_MOUSEMOVE => {
                self.mouse_moved(Some(self.point(lparam)));
                return zero;
            }
            WM_MOUSELEAVE => {
                self.tracking_leave.set(false);
                self.mouse_moved(None);
                return zero;
            }
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
                self.mouse_down(MouseButton::Left, self.point(lparam));
                return zero;
            }
            WM_RBUTTONDOWN | WM_RBUTTONDBLCLK => {
                self.mouse_down(MouseButton::Right, self.point(lparam));
                return zero;
            }
            WM_MBUTTONDOWN => {
                self.mouse_down(MouseButton::Middle, self.point(lparam));
                return zero;
            }
            WM_LBUTTONUP => {
                self.mouse_up(MouseButton::Left, self.point(lparam));
                return zero;
            }
            WM_RBUTTONUP => {
                self.mouse_up(MouseButton::Right, self.point(lparam));
                return zero;
            }
            WM_MBUTTONUP => {
                self.mouse_up(MouseButton::Middle, self.point(lparam));
                return zero;
            }
            WM_CAPTURECHANGED => {
                // Alt+Tab or a dialog took the mouse in the middle of a drag.
                if lparam.0 != self.hwnd.0 as isize
                    && let Ok(mut context) = self.context.try_borrow_mut()
                    && context.left_down
                    && matches!(context.event, Event::None)
                {
                    context.left_down = false;
                    context.active = None;
                    drop(context);
                    self.invalidate();
                }
            }
            WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
                let notches = f32::from((wparam.0 >> 16) as i16) / WHEEL_DELTA as f32;
                let mut lines = 3u32;
                // SAFETY: the query writes one u32.
                let _ = unsafe {
                    SystemParametersInfoW(
                        SPI_GETWHEELSCROLLLINES,
                        0,
                        Some((&raw mut lines).cast()),
                        SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
                    )
                };
                let lines = if lines == u32::MAX { 10.0 } else { lines.min(30) as f32 };
                self.dispatch(Event::Wheel { lines: notches * lines, horizontal: message == WM_MOUSEHWHEEL });
                return zero;
            }
            WM_KEYDOWN => {
                if self.key(wparam.0 as u16) {
                    return zero;
                }
            }
            WM_SYSKEYDOWN => {
                if wparam.0 == usize::from(VK_F4.0) {
                    // SAFETY: the window exists.
                    let _ = unsafe { PostMessageW(Some(self.hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)) };
                    return zero;
                }
                if self.key(wparam.0 as u16) {
                    return zero;
                }
            }
            // Windows only reports when this key goes up.
            WM_KEYUP | WM_SYSKEYUP if wparam.0 == usize::from(VK_SNAPSHOT.0) => {
                if self.key(VK_SNAPSHOT.0) {
                    return zero;
                }
            }
            WM_CHAR => {
                self.character(wparam.0 as u16);
                return zero;
            }
            WM_SETCURSOR if (lparam.0 & 0xFFFF) as u32 == HTCLIENT => {
                let shape = match self.cursor.get() {
                    Cursor::Arrow => IDC_ARROW,
                    Cursor::Hand => IDC_HAND,
                    Cursor::Text => IDC_IBEAM,
                    Cursor::Cross => IDC_CROSS,
                    Cursor::Move => IDC_SIZEALL,
                    Cursor::SizeWe => IDC_SIZEWE,
                    Cursor::SizeNs => IDC_SIZENS,
                    Cursor::SizeNwse => IDC_SIZENWSE,
                    Cursor::SizeNesw => IDC_SIZENESW,
                    Cursor::Hidden => PCWSTR::null(),
                };
                // SAFETY: loads a shared system cursor.
                unsafe {
                    let cursor = if shape.is_null() { None } else { LoadCursorW(None, shape).ok() };
                    SetCursor(cursor);
                }
                return Some(LRESULT(1));
            }
            WM_TIMER => {
                // SAFETY: all timers fire once.
                let _ = unsafe { KillTimer(Some(self.hwnd), wparam.0) };
                if wparam.0 == TIMER_SHOW {
                    if self.show_asked.get() {
                        if Gpu::is_ready() {
                            self.handle().show();
                        } else {
                            self.start_timer(TIMER_SHOW, DEVICE_CHECK);
                        }
                    }
                    return zero;
                }
                if wparam.0 == TIMER_WAKE || wparam.0 == TIMER_FRAME {
                    self.invalidate();
                    return zero;
                }
            }
            WM_WAKE => {
                self.waker.received();
                if let Ok(mut view) = self.view.try_borrow_mut() {
                    view.wake();
                }
                self.invalidate();
                return zero;
            }
            WM_ACTION => {
                loop {
                    let Some(event) = self.actions.borrow_mut().pop_front() else {
                        break;
                    };
                    self.dispatch(event);
                }
                return zero;
            }
            WM_GETOBJECT if lparam.0 as i32 == UiaRootObjectId => {
                let root = access::root(self.reference());
                // SAFETY: forwards the arguments of this message with a valid provider.
                return Some(unsafe { UiaReturnRawElementProvider(self.hwnd, wparam, lparam, &root) });
            }
            WM_SETTINGCHANGE | WM_SYSCOLORCHANGE | WM_THEMECHANGED | WM_POWERBROADCAST => {
                theme::refresh_system_settings();
                self.apply_look();
                self.all_dirty.set(true);
                self.invalidate();
            }
            WM_CLOSE => {
                let close = match self.view.try_borrow_mut() {
                    Ok(mut view) => view.close(&self.handle()),
                    Err(_) => false,
                };
                if close {
                    self.handle().close();
                }
                return zero;
            }
            WM_DESTROY => {
                self.set_visible(false);
                if let Ok(mut view) = self.view.try_borrow_mut() {
                    view.destroyed();
                }
            }
            _ => {}
        }
        let Ok(mut view) = self.view.try_borrow_mut() else { return None };
        view.message(&self.handle(), message, wparam, lparam)
    }
}

fn caption_index(wparam: WPARAM) -> Option<usize> {
    match wparam.0 as u32 {
        HTMINBUTTON => Some(0),
        HTMAXBUTTON => Some(1),
        HTCLOSE => Some(2),
        _ => None,
    }
}

unsafe extern "system" fn procedure(hwnd: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // SAFETY: the pointer owns one count until WM_NCDESTROY; another one keeps the host alive during this call, even
    // when the message destroys the window.
    unsafe {
        let pointer = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const Host;
        if pointer.is_null() {
            return DefWindowProcW(hwnd, message, wparam, lparam);
        }
        Rc::increment_strong_count(pointer);
        let host = Rc::from_raw(pointer);
        if message == WM_NCDESTROY {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            HOSTS.with_borrow_mut(|hosts| hosts.remove(&(hwnd.0 as isize)));
            drop(Rc::from_raw(pointer));
            return DefWindowProcW(hwnd, message, wparam, lparam);
        }
        match host.message(message, wparam, lparam) {
            Some(result) => result,
            None => DefWindowProcW(hwnd, message, wparam, lparam),
        }
    }
}

impl Ui<'_> {
    /// Empty places of `area` move the window, and a double click maximizes it.
    pub fn drag_area(&mut self, area: Rect) {
        self.context.drag_areas.push(area);
    }

    /// Minimize, maximize and close at the top right. Returns the width they take.
    pub fn caption_buttons(&mut self, area: Rect, names: [&str; 3], resizable: bool) -> f32 {
        let mut area = area;
        let c = self.colors;
        let maximized = self.context.maximized;
        let glyphs = [
            icons::WINDOW_MINIMIZE,
            if maximized { icons::WINDOW_RESTORE } else { icons::WINDOW_MAXIMIZE },
            icons::WINDOW_CLOSE,
        ];
        let mut width = 0.0;
        for index in (0..3).rev() {
            if index == 1 && !resizable {
                continue;
            }
            let place = area.cut_right(CAPTION_BUTTON);
            width += CAPTION_BUTTON;
            self.context.caption[index] = place;
            let id = Id::new("caption").with(index);
            // Reachable for assistive technology; the mouse goes through the frame of the window.
            let response = self.interact(id, place, NodeInfo::new(Role::Button, names[index]).mouse_only());
            if response.clicked {
                let hwnd = HWND(self.context.window as _);
                let command = match index {
                    0 => SC_MINIMIZE,
                    1 if maximized => SC_RESTORE,
                    1 => SC_MAXIMIZE,
                    _ => SC_CLOSE,
                };
                // SAFETY: the window exists while it draws.
                let _ = unsafe { PostMessageW(Some(hwnd), WM_SYSCOMMAND, WPARAM(command as usize), LPARAM(0)) };
            }
            let (hot, down) = (self.context.caption_hot == Some(index), self.context.caption_down == Some(index));
            let level = self.animate(id.with("hover"), if hot { 1.0 } else { 0.0 }, 100);
            let red = Color::rgb(0xC42B1C);
            let base = if index == 2 { red } else { c.hover };
            if level > 0.0 {
                self.scene.fill(place, base.fade(level * if down { 0.8 } else { 1.0 }));
            }
            let quiet = if self.context.window_active { c.text } else { c.text_muted };
            let color = if index == 2 { quiet.mix(Color::WHITE, level) } else { quiet };
            self.icon(place, glyphs[index], 10.0, color);
        }
        width
    }
}
