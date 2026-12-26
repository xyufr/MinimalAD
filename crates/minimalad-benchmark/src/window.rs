//! `test-window`: a small window with a known use of resources. The tests of this tool measure it.

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, w};

use crate::Failure;
use crate::options::Options;

/// Megabytes that the window keeps in use.
const BALLAST: usize = 32;

unsafe extern "system" fn procedure(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    // SAFETY: passes on what Windows sent.
    unsafe {
        if message == WM_DESTROY {
            PostQuitMessage(0);
        }
        DefWindowProcW(window, message, w, l)
    }
}

pub fn run(_: &Options) -> Result<(), Failure> {
    let ballast = vec![1u8; BALLAST * 1024 * 1024];
    std::hint::black_box(&ballast);
    let name = w!("MinimalADBenchmarkTestWindow");
    // SAFETY: the class outlives the window, and the message loop runs on the thread that owns it.
    unsafe {
        let instance = GetModuleHandleW(PCWSTR::null())?.into();
        let class =
            WNDCLASSW { lpfnWndProc: Some(procedure), hInstance: instance, lpszClassName: name, ..Default::default() };
        if RegisterClassW(&class) == 0 {
            return Err("The window class cannot be registered.".into());
        }
        CreateWindowExW(
            WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
            name,
            w!("MinimalAD benchmark test"),
            WS_POPUP | WS_BORDER | WS_VISIBLE,
            20,
            20,
            160,
            120,
            None,
            None,
            Some(instance),
            None,
        )?;
        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).as_bool() {
            DispatchMessageW(&message);
        }
    }
    drop(ballast);
    Ok(())
}
