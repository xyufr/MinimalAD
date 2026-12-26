//! Runs something once after a while, on this thread.

use std::cell::RefCell;
use std::collections::HashMap;
use std::time::Duration;

use minimalad_toolkit::defer;
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{KillTimer, SetTimer};

type Action = Box<dyn FnOnce()>;

thread_local! {
    static WAITING: RefCell<HashMap<usize, Action>> = RefCell::default();
}

unsafe extern "system" fn elapsed(_: HWND, _: u32, id: usize, _: u32) {
    // SAFETY: a timer of this thread.
    let _ = unsafe { KillTimer(None, id) };
    if let Some(action) = WAITING.with_borrow_mut(|w| w.remove(&id)) {
        // Not from inside of a timer procedure, which must not unwind or run a modal loop.
        defer(action);
    }
}

pub fn after(delay: Duration, action: impl FnOnce() + 'static) {
    let action: Action = Box::new(action);
    if delay.is_zero() {
        return defer(action);
    }
    // SAFETY: the callback has the right signature and lives as long as the program.
    let id = unsafe { SetTimer(None, 0, delay.as_millis() as u32, Some(elapsed)) };
    if id == 0 {
        defer(action);
    } else {
        WAITING.with_borrow_mut(|w| w.insert(id, action));
    }
}
