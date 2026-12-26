//! Shows the pages without changing anything on this PC.
//!
//! `tools_pages <disk|cleanup|startup> [Light|Sunny|Dark] [en|fr|zh] [width]x[height] [steps..]`
//!
//! Without steps, a window opens. With steps, the page runs off the screen: `click:x,y`, `double:x,y`, `right:x,y`,
//! `hover:x,y`, `key:code`, `type:text`, `wait:ms`, `frames:count` and `save:file.bmp`. Cleanup and startup show invented items, except for
//! `startup-real`, which reads this PC. `disk` uses a folder of its own unless `MINIMALAD_SCAN` names another one.

#[path = "../tests/fakes/mod.rs"]
mod fakes;

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use fakes::*;
use minimalad_core::i18n::{Language, set_language};
use minimalad_toolkit::*;
use minimalad_view_tools::{CleanupPage, DiskUsagePage, StartupPage, ToolsHost};
use windows::Win32::UI::Input::KeyboardAndMouse::VIRTUAL_KEY;

fn save(window: &Window, path: &str) {
    let Some((pixels, w, h)) = window.snapshot() else { return };
    let mut file = b"BM".to_vec();
    for value in [54 + pixels.len() as i32, 0, 54, 40, w, -h, 1 | 32 << 16, 0, 0, 0, 0, 0, 0] {
        file.extend(value.to_le_bytes());
    }
    file.extend(pixels);
    if let Err(error) = std::fs::write(path, file) {
        eprintln!("{path}: {error}");
    }
}

fn step(driver: &Driver, step: &str) {
    let (name, value) = step.split_once(':').unwrap_or((step, ""));
    let (x, y) = value.split_once(',').unwrap_or_default();
    let (x, y) = (x.parse().unwrap_or(0.0), y.parse().unwrap_or(0.0));
    match name {
        "click" => driver.click(x, y),
        "double" => driver.double_click(x, y),
        "right" => driver.right_click(x, y),
        "hover" => driver.hover(x, y),
        "key" => driver.key(VIRTUAL_KEY(value.parse().unwrap_or(0))),
        "type" => driver.write(value),
        "wait" => driver.wait(Duration::from_millis(value.parse().unwrap_or(0))),
        "frames" => {
            let (count, start) = (value.parse().unwrap_or(1u32), std::time::Instant::now());
            let before = driver.window.frame_count();
            for _ in 0..count {
                driver.window.refresh();
                driver.pump();
            }
            let drawn = driver.window.frame_count() - before;
            println!("{drawn} frames, {:.2} ms each", start.elapsed().as_secs_f64() * 1000.0 / drawn.max(1) as f64);
        }
        "save" => save(&driver.window, value),
        _ => eprintln!("unknown step {step}"),
    }
}

fn main() -> windows::core::Result<()> {
    window::initialize();
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let argument = |i: usize| arguments.get(i).map_or("", String::as_str);
    theme::set_theme(Theme::from_name(argument(1)).unwrap_or_default());
    set_language(Language::from_code(argument(2)));
    let (w, h) = argument(3).split_once('x').unwrap_or(("1000", "700"));
    let size = Size { w: w.parse().unwrap_or(1000.0), h: h.parse().unwrap_or(700.0) };
    let folder = (argument(0) == "disk" && std::env::var_os("MINIMALAD_SCAN").is_none()).then(Folder::sample);
    let make = |host: ToolsHost| match argument(0) {
        "cleanup" => {
            let pause = Duration::from_millis(120);
            Tool::Cleanup(CleanupPage::with(host, Arc::new(FakeCleanup { pause, ..Default::default() }).run()))
        }
        "startup" => Tool::Startup(StartupPage::with(host, Arc::new(FakeStartup::default()))),
        "startup-real" => Tool::Startup(StartupPage::new(host)),
        "disk-empty" => Tool::Disk(DiskUsagePage::new(host)),
        _ => {
            let mut page = DiskUsagePage::new(host);
            let path = std::env::var_os("MINIMALAD_SCAN").map(Into::into).or(folder.as_ref().map(|f| f.0.clone()));
            page.scan(path.unwrap_or_default());
            Tool::Disk(page)
        }
    };
    if arguments.len() > 4 {
        let driver = Driver::new(size, make);
        for value in &arguments[4..] {
            step(&driver, value);
        }
        println!("{:?}", driver.status());
        return Ok(());
    }
    let log = Rc::new(Log::default());
    let mut tool = make(host(&log));
    tool.page().visible(true);
    let options = WindowOptions {
        title: "MinimalAD".into(),
        kind: window::Kind::Popup,
        size: Size { w: size.w + 32.0, h: size.h + 32.0 },
        ..Default::default()
    };
    let _window = Window::open(options, Rc::new(RefCell::new(Main { tool, log })))?;
    run();
    Ok(())
}
