//! A real window, off the screen, driven by the messages Windows would send.

use std::cell::RefCell;
use std::rc::Rc;

use minimalad_toolkit::window::{initialize, monitor_at};
use minimalad_toolkit::*;
use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

#[derive(Default)]
struct Form {
    clicks: u32,
    text: String,
    submitted: u32,
    checked: bool,
    choice: usize,
    table: TableState,
    cells: usize,
    prompt: Option<Prompt>,
    answer: Option<usize>,
    job: Task<u32>,
    result: u32,
    waker: Option<Waker>,
}

impl View for Form {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        self.waker.get_or_insert_with(|| ui.waker().clone());
        if let Some(value) = self.job.poll() {
            self.result = value;
        }
        if ui.button("button", rect(10.0, 10.0, 100.0, 30.0), None, "Button", ButtonKind::Primary).clicked {
            self.clicks += 1;
        }
        let response = ui.text_box("text", rect(10.0, 50.0, 200.0, 30.0), "Text", &mut self.text);
        self.submitted += u32::from(response.submitted);
        for _ in 0..2 {
            ui.label(rect(220.0, 50.0, 100.0, 20.0), "Drawn twice", TextStyle::default(), ui.colors.text);
        }
        ui.check_box("check", rect(10.0, 90.0, 200.0, 30.0), &mut self.checked, "Check");
        let items = ["One", "Two", "Three"];
        if let Some(i) = ui.combo("combo", rect(220.0, 10.0, 100.0, 30.0), "Choice", &items, self.choice) {
            self.choice = i;
        }
        let columns = [Column::share("Name", 1.0).sortable()];
        let mut cells = 0;
        ui.table(
            "table",
            rect(10.0, 130.0, 300.0, 200.0),
            "Rows",
            &columns,
            1_000_000,
            &mut self.table,
            |ui, row, _, area| {
                cells += 1;
                ui.cell_text(area, format!("Row {row}"), Align::Start);
            },
        );
        self.cells = cells;
        if let Some(prompt) = &self.prompt
            && let Some(answer) = ui.prompt("prompt", prompt)
        {
            self.answer = Some(answer);
            self.prompt = None;
        }
    }
}

struct Driver {
    window: Window,
    form: Rc<RefCell<Form>>,
}

impl Driver {
    fn new() -> Self {
        initialize();
        let form = Rc::new(RefCell::new(Form::default()));
        let options = WindowOptions {
            kind: window::Kind::Popup,
            size: Size { w: 400.0, h: 350.0 },
            place: window::Place::At(-30000, -30000),
            software: true,
            no_activate: true,
            ..Default::default()
        };
        let window = Window::open(options, form.clone()).unwrap();
        Self { window, form }
    }

    fn send(&self, message: u32, wparam: usize, lparam: isize) {
        // SAFETY: the window belongs to this thread.
        unsafe { SendMessageW(self.window.hwnd(), message, Some(WPARAM(wparam)), Some(LPARAM(lparam))) };
        self.pump();
    }

    fn pump(&self) {
        let mut message = MSG::default();
        // SAFETY: handles the queue of this thread.
        unsafe {
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&message);
            }
            let _ = windows::Win32::Graphics::Gdi::UpdateWindow(self.window.hwnd());
        }
    }

    fn click(&self, x: f32, y: f32) {
        let scale = self.window.scale();
        let at = ((x * scale) as isize) | (((y * scale) as isize) << 16);
        self.send(WM_MOUSEMOVE, 0, at);
        self.send(WM_LBUTTONDOWN, 1, at);
        self.send(WM_LBUTTONUP, 0, at);
    }

    fn key(&self, key: VIRTUAL_KEY) {
        self.send(WM_KEYDOWN, key.0.into(), 0);
    }

    fn write(&self, text: &str) {
        for unit in text.encode_utf16() {
            self.send(WM_CHAR, unit.into(), 0);
        }
    }
}

#[test]
fn reacts_to_mouse_and_keyboard() {
    let d = Driver::new();
    d.click(50.0, 25.0);
    assert_eq!(d.form.borrow().clicks, 1);
    d.key(VK_SPACE);
    d.key(VK_RETURN);
    assert_eq!(d.form.borrow().clicks, 3, "the clicked button has the focus");

    d.click(50.0, 65.0);
    d.write("a漢😀");
    d.key(VK_LEFT);
    d.write("b");
    assert_eq!(d.form.borrow().text, "a漢b😀");
    d.key(VK_RETURN);
    assert_eq!(d.form.borrow().submitted, 1);
    d.key(VK_TAB);
    d.key(VK_SPACE);
    assert!(d.form.borrow().checked, "Tab goes to the check box");

    // A press that ends elsewhere is not a click.
    let scale = d.window.scale();
    d.send(WM_LBUTTONDOWN, 1, ((50.0 * scale) as isize) | (((25.0 * scale) as isize) << 16));
    d.send(WM_LBUTTONUP, 0, ((390.0 * scale) as isize) | (((25.0 * scale) as isize) << 16));
    assert_eq!(d.form.borrow().clicks, 3);
    d.window.close();
    assert!(!d.window.is_open());
}

#[test]
fn menus_cover_the_page() {
    let d = Driver::new();
    d.click(270.0, 25.0);
    // The list opens below the box, over the table; the second item is 32 units further down.
    d.click(270.0, 48.0 + 32.0 + 16.0);
    assert_eq!(d.form.borrow().choice, 1);
    assert!(d.form.borrow().table.selected.is_empty());
    d.click(270.0, 25.0);
    d.key(VK_DOWN);
    d.key(VK_RETURN);
    assert_eq!(d.form.borrow().choice, 2);
    d.click(270.0, 25.0);
    d.key(VK_ESCAPE);
    d.click(50.0, 25.0);
    assert_eq!((d.form.borrow().choice, d.form.borrow().clicks), (2, 1), "Escape closed the list");
}

#[test]
fn a_million_rows_cost_one_screen() {
    let d = Driver::new();
    d.click(50.0, 180.0);
    assert_eq!(d.form.borrow().table.current, Some(0));
    d.key(VK_END);
    for _ in 0..80 {
        d.window.refresh();
        d.pump();
    }
    let form = d.form.borrow();
    assert_eq!(form.table.current, Some(999_999));
    assert!(form.cells < 12, "{} cells", form.cells);
    drop(form);
    d.click(50.0, 145.0);
    assert_eq!(d.form.borrow().table.sort, Some((0, false)));
}

#[test]
fn the_wheel_scrolls_and_comes_to_rest() {
    let d = Driver::new();
    d.click(50.0, 180.0);
    assert_eq!(d.form.borrow().table.current, Some(0));
    let scale = d.window.scale();
    let at = LPARAM(((50.0 * scale) as isize) | (((180.0 * scale) as isize) << 16));
    // Both at once: the real mouse is elsewhere, so Windows soon reports that it left.
    // SAFETY: the window belongs to this thread.
    unsafe {
        SendMessageW(d.window.hwnd(), WM_MOUSEMOVE, None, Some(at));
        SendMessageW(d.window.hwnd(), WM_MOUSEWHEEL, Some(WPARAM((-120i16 as u16 as usize) << 16)), None);
    }
    for _ in 0..60 {
        std::thread::sleep(std::time::Duration::from_millis(16));
        d.pump();
    }
    let before = d.window.frame_count();
    std::thread::sleep(std::time::Duration::from_millis(100));
    d.pump();
    assert_eq!(d.window.frame_count(), before, "the animation has to end");
    d.click(50.0, 180.0);
    assert!(d.form.borrow().table.current.unwrap() > 0, "the rows must have moved");
}

#[test]
fn prompts_block_the_page() {
    let d = Driver::new();
    d.form.borrow_mut().prompt = Some(Prompt::confirm("Title", "Text", "Yes", "No").destructive());
    d.window.refresh();
    d.pump();
    d.click(50.0, 25.0);
    assert_eq!(d.form.borrow().clicks, 0);
    d.key(VK_RETURN);
    assert_eq!(d.form.borrow().answer, Some(1), "Enter must not delete");
    d.click(50.0, 25.0);
    assert_eq!(d.form.borrow().clicks, 1);
}

#[test]
fn background_work_wakes_the_window() {
    let d = Driver::new();
    let waker = d.form.borrow().waker.clone().unwrap();
    d.form.borrow_mut().job.start(&waker, || 42);
    let begun = std::time::Instant::now();
    while d.form.borrow().result == 0 && begun.elapsed().as_secs() < 5 {
        std::thread::sleep(std::time::Duration::from_millis(5));
        d.pump();
    }
    assert_eq!(d.form.borrow().result, 42);
}

#[test]
fn nothing_is_drawn_without_a_change() {
    let d = Driver::new();
    for _ in 0..40 {
        std::thread::sleep(std::time::Duration::from_millis(10));
        d.pump();
    }
    let before = d.window.frame_count();
    for _ in 0..20 {
        d.window.refresh();
        d.pump();
    }
    assert_eq!(d.window.frame_count(), before);
    d.window.hide();
    assert!(!d.window.is_visible());
    d.window.show();
    assert!(d.window.frame_count() > before);
}

#[test]
fn accessibility_clients_see_and_press_the_widgets() {
    use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
    use windows::Win32::UI::Accessibility::*;
    use windows::core::BSTR;
    let d = Driver::new();
    let (hwnd, done) = (d.window.hwnd().0 as isize, std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)));
    let finished = done.clone();
    // The client has to be on another thread, because the window must answer meanwhile.
    let client = std::thread::spawn(move || {
        initialize();
        // SAFETY: plain COM calls; the window lives until the thread is joined.
        let result = unsafe {
            (|| -> windows::core::Result<Vec<String>> {
                let automation: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)?;
                let root = automation.ElementFromHandle(windows::Win32::Foundation::HWND(hwnd as _))?;
                let all = root.FindAll(TreeScope_Children, &automation.CreateTrueCondition()?)?;
                let mut names = Vec::new();
                for i in 0..all.Length()? {
                    let element = all.GetElement(i)?;
                    let name = String::from_utf16_lossy(&element.CurrentName()?);
                    if name == "Button" {
                        element.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)?.Invoke()?;
                    } else if name == "Text" {
                        let value: IUIAutomationValuePattern = element.GetCurrentPatternAs(UIA_ValuePatternId)?;
                        value.SetValue(&BSTR::from("automated"))?;
                    }
                    names.push(name);
                }
                Ok(names)
            })()
        };
        finished.store(true, std::sync::atomic::Ordering::Release);
        result
    });
    let begun = std::time::Instant::now();
    while !done.load(std::sync::atomic::Ordering::Acquire) && begun.elapsed().as_secs() < 20 {
        std::thread::sleep(std::time::Duration::from_millis(2));
        d.pump();
    }
    let names = client.join().unwrap().unwrap();
    d.pump();
    assert!(names.iter().any(|n| n == "Check") && names.iter().any(|n| n == "Row 0"), "{names:?}");
    // The same id twice would send assistive programs round in circles.
    assert_eq!(names.iter().filter(|n| *n == "Drawn twice").count(), 1, "{names:?}");
    assert_eq!(d.form.borrow().clicks, 1);
    assert_eq!(d.form.borrow().text, "automated");
}

#[test]
fn knows_the_monitors() {
    initialize();
    let (all, work, dpi) = monitor_at((0, 0));
    assert!(all.right > all.left && work.bottom <= all.bottom && dpi >= 96.0, "{all:?} {work:?} {dpi}");
}

struct Filled(Color);

impl View for Filled {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        ui.scene.fill(rect(0.0, 0.0, 100.0, 100.0), self.0);
    }
}

/// Windows drops the pixels of an ordinary window while it is hidden, and accepts none before it is visible.
#[test]
fn an_ordinary_window_without_graphics_device_keeps_its_picture() {
    use windows::Win32::Graphics::Gdi::{GetDC, GetPixel, ReleaseDC};
    initialize();
    let view = Rc::new(RefCell::new(Filled(Color::rgb(0xFF0000))));
    let options = WindowOptions {
        kind: window::Kind::Popup,
        size: Size { w: 100.0, h: 100.0 },
        // Windows gives such a window no pixels outside the screen, so it appears for a moment.
        place: window::Place::At(0, 0),
        software: true,
        opaque: true,
        no_activate: true,
        show: false,
        ..Default::default()
    };
    let window = Window::open(options, view.clone()).unwrap();
    let pixel = || {
        // SAFETY: the DC of a window of this thread, released here.
        unsafe {
            let dc = GetDC(Some(window.hwnd()));
            let color = GetPixel(dc, 20, 20);
            ReleaseDC(Some(window.hwnd()), dc);
            color.0
        }
    };
    window.show();
    assert_eq!(pixel(), 0x0000FF, "GDI has red in the lowest byte");
    window.hide();
    view.borrow_mut().0 = Color::rgb(0x0000FF);
    window.show();
    assert_eq!(pixel(), 0xFF0000);
    window.close();
}
