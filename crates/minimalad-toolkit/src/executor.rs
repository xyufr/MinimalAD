//! Running code on the UI thread later, and work on other threads.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::w;

/// Posted to a window when one of its background tasks has news.
pub(crate) const WM_WAKE: u32 = WM_APP + 1;
const WM_RUN: u32 = WM_APP + 2;

type Local = Box<dyn FnOnce()>;
type Remote = Box<dyn FnOnce() + Send>;

thread_local! {
    static LOCAL: RefCell<VecDeque<Local>> = const { RefCell::new(VecDeque::new()) };
    static REMOTE: Arc<Mutex<VecDeque<Remote>>> = Arc::default();
    static WINDOW: Cell<HWND> = const { Cell::new(HWND(std::ptr::null_mut())) };
}

fn executor_window() -> HWND {
    let existing = WINDOW.get();
    if !existing.is_invalid() {
        return existing;
    }
    // SAFETY: registers a class with a static name and creates a message-only window on this thread.
    let hwnd = unsafe {
        let instance = GetModuleHandleW(None).unwrap_or_default();
        let class = WNDCLASSW {
            lpfnWndProc: Some(procedure),
            hInstance: instance.into(),
            lpszClassName: w!("MinimalAD.Executor"),
            ..Default::default()
        };
        RegisterClassW(&class);
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("MinimalAD.Executor"),
            w!(""),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            Some(instance.into()),
            None,
        )
    };
    let hwnd = hwnd.unwrap_or_default();
    WINDOW.set(hwnd);
    hwnd
}

unsafe extern "system" fn procedure(hwnd: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if message != WM_RUN {
        // SAFETY: forwards the arguments of this call.
        return unsafe { DefWindowProcW(hwnd, message, wparam, lparam) };
    }
    // Only what is queued now: closures that queue more closures must not starve the input.
    let count = LOCAL.with_borrow(VecDeque::len);
    for _ in 0..count {
        let Some(run) = LOCAL.with_borrow_mut(VecDeque::pop_front) else {
            break;
        };
        run();
    }
    let remote = REMOTE.with(|queue| std::mem::take(&mut *queue.lock().unwrap_or_else(|e| e.into_inner())));
    for run in remote {
        run();
    }
    if LOCAL.with_borrow(|q| !q.is_empty()) {
        // SAFETY: posts to the window that is handling this message.
        let _ = unsafe { PostMessageW(Some(hwnd), WM_RUN, WPARAM(0), LPARAM(0)) };
    }
    LRESULT(0)
}

/// Runs `action` on this thread after the current event, when no view is borrowed.
/// Opening windows and modal dialogs belongs here.
pub fn defer(action: impl FnOnce() + 'static) {
    LOCAL.with_borrow_mut(|queue| queue.push_back(Box::new(action)));
    // SAFETY: the window belongs to this thread and lives as long as it.
    let _ = unsafe { PostMessageW(Some(executor_window()), WM_RUN, WPARAM(0), LPARAM(0)) };
}

/// Lets other threads run code on the UI thread.
#[derive(Clone)]
pub struct UiHandle {
    queue: Arc<Mutex<VecDeque<Remote>>>,
    window: isize,
}

impl UiHandle {
    /// Must be called on the UI thread.
    pub fn current() -> Self {
        Self { queue: REMOTE.with(Arc::clone), window: executor_window().0 as isize }
    }

    pub fn post(&self, action: impl FnOnce() + Send + 'static) {
        self.queue.lock().unwrap_or_else(|e| e.into_inner()).push_back(Box::new(action));
        // SAFETY: a window that is gone only makes the call fail.
        let _ = unsafe { PostMessageW(Some(HWND(self.window as _)), WM_RUN, WPARAM(0), LPARAM(0)) };
    }
}

/// Makes a window look at its tasks and redraw. Any thread may call it, as often as it likes.
#[derive(Clone)]
pub struct Waker(Arc<WakerState>);

struct WakerState {
    window: isize,
    pending: AtomicBool,
}

impl Waker {
    pub(crate) fn new(hwnd: HWND) -> Self {
        Self(Arc::new(WakerState { window: hwnd.0 as isize, pending: AtomicBool::new(false) }))
    }

    pub fn wake(&self) {
        // One message at a time, however fast a scan reports progress.
        if !self.0.pending.swap(true, Ordering::AcqRel) {
            // SAFETY: a window that is gone only makes the call fail.
            let _ = unsafe { PostMessageW(Some(HWND(self.0.window as _)), WM_WAKE, WPARAM(0), LPARAM(0)) };
        }
    }

    pub(crate) fn received(&self) {
        self.0.pending.store(false, Ordering::Release);
    }
}

/// The result of work on another thread. A view polls it in `ui`, which runs again when the work is done.
pub struct Task<T> {
    result: Arc<Mutex<Option<T>>>,
    running: bool,
}

impl<T> Default for Task<T> {
    fn default() -> Self {
        Self { result: Arc::default(), running: false }
    }
}

static RUNNING: AtomicUsize = AtomicUsize::new(0);

/// How many [`Task`]s and other threads with a [`Running`] work right now, for the developer overlay.
pub fn running_tasks() -> usize {
    RUNNING.load(Ordering::Relaxed)
}

/// Counts a thread that is not a [`Task`] until it is dropped.
pub struct Running;

impl Default for Running {
    fn default() -> Self {
        Self::new()
    }
}

impl Running {
    pub fn new() -> Self {
        RUNNING.fetch_add(1, Ordering::Relaxed);
        Self
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        RUNNING.fetch_sub(1, Ordering::Relaxed);
    }
}

impl<T: Send + 'static> Task<T> {
    /// Starts `work` on its own thread. The result of an earlier start is dropped.
    pub fn start(&mut self, waker: &Waker, work: impl FnOnce() -> T + Send + 'static) {
        let result = Arc::new(Mutex::new(None));
        self.result = result.clone();
        let waker = waker.clone();
        let started = std::thread::Builder::new().name("task".into()).spawn(move || {
            let running = Running::new();
            let value = work();
            drop(running);
            *result.lock().unwrap_or_else(|e| e.into_inner()) = Some(value);
            waker.wake();
        });
        self.running = started.is_ok();
    }

    /// The result, once.
    pub fn poll(&mut self) -> Option<T> {
        if !self.running {
            return None;
        }
        let value = self.result.lock().unwrap_or_else(|e| e.into_inner()).take()?;
        self.running = false;
        Some(value)
    }

    pub fn is_running(&self) -> bool {
        self.running
    }

    /// Forgets the work. It runs to its end, but its result is dropped.
    pub fn abandon(&mut self) {
        *self = Self::default();
    }
}
