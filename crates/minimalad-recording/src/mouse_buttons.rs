//! Notices mouse clicks in all programs through raw input. A global mouse hook would see the same, but could slow the
//! mouse down for the whole system.

use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON, VK_RBUTTON};
use windows::Win32::UI::Input::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::w;

use crate::pointer_effects::{LEFT_COLOR, RIGHT_COLOR};

/// Create, use and drop it on one thread that works in physical pixels.
pub(crate) struct MouseButtons {
    window: Option<HWND>,
    left_down: bool,
    right_down: bool,
}

/// The buttons pressed since the last call, and where.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Clicks {
    pub left: bool,
    pub right: bool,
    pub x: i32,
    pub y: i32,
}

impl MouseButtons {
    pub fn new() -> Self {
        // Only a place for the messages; `read` takes them out of the queue. Without it, only taps can be missed.
        // SAFETY: a system class and constant strings; the window is destroyed on drop.
        let window = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                None,
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                None,
                None,
            )
        }
        .ok();
        if let Some(window) = window {
            register(RIDEV_INPUTSINK, window);
        }
        Self { window, left_down: false, right_down: false }
    }

    /// Color of the button that is held down, if any.
    pub fn held(&self) -> Option<u32> {
        if self.left_down { Some(LEFT_COLOR) } else { self.right_down.then_some(RIGHT_COLOR) }
    }

    /// Clicks on `ignored_window` do not count.
    pub fn read(&mut self, ignored_window: HWND) -> Clicks {
        // The state belongs to the physical buttons, which left-handed people can swap.
        // SAFETY: plain calls with valid outputs in the whole function.
        let swapped = unsafe { GetSystemMetrics(SM_SWAPBUTTON) } != 0;
        let (left_key, right_key) = if swapped { (VK_RBUTTON, VK_LBUTTON) } else { (VK_LBUTTON, VK_RBUTTON) };
        let mut left = pressed(left_key.0, &mut self.left_down);
        let mut right = pressed(right_key.0, &mut self.right_down);
        // Afterwards, so that a press seen above is not reported again next time.
        let presses = self.read_presses();
        let (left_flag, right_flag) = (RI_MOUSE_LEFT_BUTTON_DOWN as u16, RI_MOUSE_RIGHT_BUTTON_DOWN as u16);
        let (left_flag, right_flag) = if swapped { (right_flag, left_flag) } else { (left_flag, right_flag) };
        left |= presses & left_flag != 0;
        right |= presses & right_flag != 0;
        if !left && !right {
            return Clicks::default();
        }
        let mut point = POINT::default();
        // SAFETY: as above.
        unsafe {
            let _ = GetCursorPos(&mut point);
            if !ignored_window.is_invalid() && GetAncestor(WindowFromPoint(point), GA_ROOT) == ignored_window {
                self.left_down = false;
                self.right_down = false;
                return Clicks::default();
            }
        }
        Clicks { left, right, x: point.x, y: point.y }
    }

    /// All buttons pressed since the last call, however short.
    fn read_presses(&self) -> u16 {
        let mut pressed = 0;
        let Some(window) = self.window else { return 0 };
        let mut message = MSG::default();
        // SAFETY: the window belongs to this thread. The buffer holds the data of a mouse, and its size is passed along.
        unsafe {
            while PeekMessageW(&mut message, Some(window), WM_INPUT, WM_INPUT, PM_REMOVE).as_bool() {
                let mut input = RAWINPUT::default();
                let mut size = size_of::<RAWINPUT>() as u32;
                let handle = HRAWINPUT(message.lParam.0 as *mut _);
                let header = size_of::<RAWINPUTHEADER>() as u32;
                let read = GetRawInputData(handle, RID_INPUT, Some((&raw mut input).cast()), &mut size, header);
                if read != u32::MAX && input.header.dwType == RIM_TYPEMOUSE.0 {
                    pressed |= input.data.mouse.Anonymous.Anonymous.usButtonFlags;
                }
                // Frees the data.
                DefWindowProcW(window, message.message, message.wParam, message.lParam);
            }
        }
        pressed
    }
}

impl Drop for MouseButtons {
    fn drop(&mut self) {
        if let Some(window) = self.window {
            register(RIDEV_REMOVE, HWND::default());
            // SAFETY: created by this thread and destroyed once.
            let _ = unsafe { DestroyWindow(window) };
        }
    }
}

fn pressed(key: u16, down: &mut bool) -> bool {
    let was_down = *down;
    // The lowest bit is not used: it should report short taps, but is lost when another program asks first.
    // SAFETY: plain call.
    *down = unsafe { GetAsyncKeyState(i32::from(key)) } < 0;
    *down && !was_down
}

fn register(flags: RAWINPUTDEVICE_FLAGS, window: HWND) {
    let mouse = RAWINPUTDEVICE { usUsagePage: 1, usUsage: 2, dwFlags: flags, hwndTarget: window };
    // SAFETY: the structure is valid and its size is passed along.
    let _ = unsafe { RegisterRawInputDevices(&[mouse], size_of::<RAWINPUTDEVICE>() as u32) };
}
