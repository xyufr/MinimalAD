//! Runs something on this thread after a delay.

use std::cell::RefCell;
use std::collections::HashMap;
use std::time::Duration;

use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{KillTimer, SetTimer};

thread_local!(static WAITING: RefCell<HashMap<usize, Box<dyn FnOnce()>>> = RefCell::default());

pub fn after(delay: Duration, action: impl FnOnce() + 'static) {
    // SAFETY: a timer without a window belongs to this thread, whose message loop calls the procedure.
    let id = unsafe { SetTimer(None, 0, delay.as_millis() as u32, Some(run)) };
    if id == 0 {
        minimalad_toolkit::defer(action);
    } else {
        WAITING.with_borrow_mut(|w| w.insert(id, Box::new(action)));
    }
}

unsafe extern "system" fn run(_: HWND, _: u32, id: usize, _: u32) {
    // SAFETY: the timer of this call; it fires once.
    let _ = unsafe { KillTimer(None, id) };
    if let Some(action) = WAITING.with_borrow_mut(|w| w.remove(&id)) {
        action();
    }
}
