//! Every widget on one page, for looking at them and for trying the keyboard.
//! `gallery [Light|Sunny|Dark] [seconds]` closes by itself after the given time.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use minimalad_toolkit::charts::{ChartOptions, Series};
use minimalad_toolkit::widgets::{BODY, RowButton, TITLE};
use minimalad_toolkit::window::{self, initialize};
use minimalad_toolkit::*;

struct Gallery {
    page: usize,
    text: String,
    search: String,
    on: bool,
    switch: bool,
    choice: usize,
    segment: usize,
    table: TableState,
    prompt: Option<Prompt>,
    values: Vec<f32>,
    frames: u32,
}

impl View for Gallery {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        let c = ui.colors;
        let mut area = ui.bounds();
        let mut bar = area.cut_top(window::TITLE_BAR);
        ui.drag_area(bar);
        let caption = bar.cut_right(138.0);
        ui.caption_buttons(rect(caption.x, 0.0, caption.w, 32.0), ["Minimize", "Maximize", "Close"], true);
        ui.logo(rect(14.0, 10.0, 28.0, 28.0));
        ui.label(rect(52.0, 0.0, 200.0, 48.0), "MinimalAD gallery", TITLE, c.text);

        let mut side = area.cut_left(210.0).inset(10.0);
        let items = [
            (icons::HOME, "Overview"),
            (icons::PULSE, "Performance"),
            (icons::SHIELD, "Antivirus"),
            (icons::DISK, "Disk"),
        ];
        for (i, (icon, text)) in items.iter().enumerate() {
            if ui.nav_item(("nav", i), side.cut_top(38.0), icon, text, self.page == i) {
                self.page = i;
            }
            side.cut_top(2.0);
        }

        let mut page = area.inset(16.0);
        let top = page.cut_top(250.0);
        let mut columns = top.columns(2, 16.0);
        let mut left = ui.card(columns.next().unwrap(), 16.0);
        let line = left.cut_top(24.0);
        ui.label(line, "Controls", TITLE, c.text);
        left.cut_top(8.0);
        let buttons = [
            RowButton::new("primary", "Scan now").primary().icon(icons::SEARCH),
            RowButton::new("secondary", "Secondary"),
            RowButton::new("off", "Disabled").enabled(false),
            RowButton::new("ask", "Delete").kind(ButtonKind::Danger),
        ];
        let (clicked, h) = ui.button_row(left, &buttons);
        if clicked == Some(3) {
            let text = "The file will be moved to the recycle bin. ".repeat(4);
            self.prompt = Some(Prompt::confirm("Delete this file?", text, "Delete", "Cancel").destructive());
        }
        left.cut_top(h + 10.0);
        let mut line = left.cut_top(32.0);
        ui.text_box("text", line.cut_left(180.0), "Name", &mut self.text);
        line.cut_left(10.0);
        ui.search_box("search", line, "Search", &mut self.search);
        left.cut_top(8.0);
        let mut line = left.cut_top(32.0);
        ui.check_box("check", line.cut_left(150.0), &mut self.on, "Check box");
        ui.switch("switch", line, &mut self.switch, "Run at startup");
        left.cut_top(8.0);
        let mut line = left.cut_top(32.0);
        if let Some(i) =
            ui.combo("combo", line.cut_left(160.0), "Interval", &["500 ms", "1 s", "2 s", "5 s"], self.choice)
        {
            self.choice = i;
        }
        line.cut_left(10.0);
        if let Some(i) = ui.segmented("segment", line, "Range", &["60 s", "5 min", "24 h"], self.segment) {
            self.segment = i;
        }

        let mut right = ui.card(columns.next().unwrap(), 16.0);
        let mut line = right.cut_top(24.0);
        ui.label(line.cut_left(120.0), "Processor", TITLE, c.text);
        ui.badge(rect(line.right() - 90.0, line.y + 1.0, 90.0, 22.0), "Protected", c.ok, c.ok_text);
        let ring = right.cut_left(110.0);
        ui.ring("ring", ring.centered(96.0, 96.0), Some(0.42), 9.0, c.series[0], "42 %");
        right.cut_left(12.0);
        let half: Vec<f32> = self.values.iter().map(|v| v * 0.6 + 10.0).collect();
        let series = [
            Series { name: "CPU", color: c.series[0], values: &self.values },
            Series { name: "RAM", color: c.series[1], values: &half },
        ];
        let time = |ago: usize| format!("{ago} s ago");
        ui.line_chart(
            right.cut_top(120.0),
            &series,
            &ChartOptions { scale: true, time: Some(&time), ..Default::default() },
        );
        right.cut_top(8.0);
        ui.progress("progress", right.cut_top(6.0), Some(0.6));
        right.cut_top(8.0);
        ui.progress("endless", right.cut_top(6.0), None);

        page.cut_top(16.0);
        let columns = [
            Column::share("Name", 2.0).sortable(),
            Column::fixed("Size", 110.0).end().sortable(),
            Column::fixed("", 120.0),
        ];
        let state = &mut self.table;
        ui.card_filled(page, |ui, table| {
            ui.table("table", table, "Files", &columns, 100_000, state, |ui, row, column, place| match column {
                0 => ui.label(
                    place,
                    format!("C:\\Users\\someone\\a rather long folder name\\file {row}.txt"),
                    BODY,
                    c.text,
                ),
                1 => ui.cell_text(place, format!("{} KB", row * 7), Align::End),
                _ => {
                    ui.button(("open", row), place.inset_xy(0.0, 4.0), None, "Open", ButtonKind::Secondary);
                }
            });
        });
        if let Some(prompt) = &self.prompt
            && ui.prompt("prompt", prompt).is_some()
        {
            self.prompt = None;
        }
    }

    fn destroyed(&mut self) {
        println!("frames: {}", self.frames);
        window::quit(0);
    }

    fn presented(&mut self, _: Frame) {
        self.frames += 1;
    }
}

fn main() -> windows::core::Result<()> {
    initialize();
    let mut arguments = std::env::args().skip(1);
    if let Some(theme) = arguments.next().and_then(|a| Theme::from_name(&a)) {
        theme::set_theme(theme);
    }
    let view = Gallery {
        page: 0,
        text: "Text".into(),
        search: String::new(),
        on: true,
        switch: true,
        choice: 1,
        segment: 0,
        table: TableState::multi().sorted_by(1, true),
        prompt: None,
        values: (0..60).map(|i| 40.0 + 30.0 * (i as f32 / 5.0).sin()).collect(),
        frames: 0,
    };
    let options = WindowOptions {
        title: "MinimalAD gallery".into(),
        size: Size { w: 1100.0, h: 720.0 },
        backdrop: true,
        ..Default::default()
    };
    let window = Window::open(options, Rc::new(RefCell::new(view)))?;
    if let Some(seconds) = arguments.next().and_then(|s| s.parse().ok()) {
        let ui = UiHandle::current();
        let hwnd = window.hwnd().0 as isize;
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(seconds));
            ui.post(move || {
                // SAFETY: closes the window of this program on its own thread.
                let _ = unsafe {
                    windows::Win32::UI::WindowsAndMessaging::DestroyWindow(windows::Win32::Foundation::HWND(hwnd as _))
                };
            });
        });
    }
    std::process::exit(run());
}
