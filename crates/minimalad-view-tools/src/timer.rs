//! Runs something on this thread after a delay, also while the window is hidden and draws nothing.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{KillTimer, SetTimer};

thread_local!(static WAITING: RefCell<HashMap<usize, Rc<dyn Fn()>>> = RefCell::default());

/// Stops when dropped.
pub(crate) struct Timer(usize);

impl Timer {
    pub fn after(delay: Duration, action: impl Fn() + 'static) -> Self {
        // SAFETY: a timer without a window belongs to this thread, whose message loop calls the procedure.
        let id = unsafe { SetTimer(None, 0, delay.as_millis() as u32, Some(run)) };
        if id != 0 {
            WAITING.with_borrow_mut(|w| w.insert(id, Rc::new(action)));
        }
        Self(id)
    }
}

impl Drop for Timer {
    fn drop(&mut self) {
        if WAITING.with_borrow_mut(|w| w.remove(&self.0)).is_some() {
            // SAFETY: set by this thread and not stopped yet.
            let _ = unsafe { KillTimer(None, self.0) };
        }
    }
}

unsafe extern "system" fn run(_: HWND, _: u32, id: usize, _: u32) {
    // SAFETY: the timer of this call; it fires once.
    let _ = unsafe { KillTimer(None, id) };
    if let Some(action) = WAITING.with_borrow_mut(|w| w.remove(&id)) {
        action();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::time::Instant;
    use windows::Win32::UI::WindowsAndMessaging::{DispatchMessageW, MSG, PM_REMOVE, PeekMessageW};

    #[test]
    fn fires_once_unless_dropped() {
        let count = Rc::new(Cell::new(0));
        let add = |by: i32| {
            let count = count.clone();
            move || count.set(count.get() + by)
        };
        let _kept = Timer::after(Duration::from_millis(20), add(1));
        drop(Timer::after(Duration::from_millis(20), add(100)));
        let end = Instant::now() + Duration::from_millis(300);
        while Instant::now() < end {
            let mut message = MSG::default();
            // SAFETY: handles the queue of this thread.
            unsafe {
                while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                    DispatchMessageW(&message);
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(count.get(), 1);
    }
}
