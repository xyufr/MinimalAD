//! A program that used a software window must end cleanly. This needs its own main thread, so it has no test harness: a
//! crash at the end of the process is an exit code other than 0.

use minimalad_toolkit::window::{self, Kind, Place, WindowOptions};
use minimalad_toolkit::*;

struct Plain;

impl View for Plain {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        ui.label(ui.bounds(), "Text", TextStyle::default(), ui.colors.text);
    }
}

fn main() {
    window::initialize();
    let options = WindowOptions {
        kind: Kind::Popup,
        software: true,
        no_activate: true,
        place: Place::At(-20_000, -20_000),
        size: Size { w: 1200.0, h: 800.0 },
        ..Default::default()
    };
    let window = Window::open(options, std::rc::Rc::new(std::cell::RefCell::new(Plain))).unwrap();
    for _ in 0..3 {
        window.refresh();
        // SAFETY: the window belongs to this thread.
        let _ = unsafe { windows::Win32::Graphics::Gdi::UpdateWindow(window.hwnd()) };
    }
    assert!(window.frame_count() > 0);
    window.close();
}
