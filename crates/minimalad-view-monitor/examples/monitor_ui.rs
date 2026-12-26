//! Shows the windows of the monitor with live values, for looking at them and for measuring.
//!
//! `monitor_ui [strip|flyout|settings|overlay] [Light|Sunny|Dark] [en|fr|zh] [seconds] [options]`
//! Options: `--mode=Compact|Standard|Graph`, `--place=taskbar|floating|tray`, `--at=x,y`, `--all` metrics, `--light` or
//! `--dark` strip, `--size=WxH` of the settings, `--scroll=units`, `--font=name`, `--empty` alert log, `--measure`.
//!
//! Nothing is saved, and the alert log lies in the temporary folder.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use minimalad_core::config::*;
use minimalad_core::i18n::{Language, set_language};
use minimalad_core::time::Ticks;
use minimalad_performance::Monitor;
use minimalad_performance::SpikeIncident;
use minimalad_performance::self_metrics::SelfSampler;
use minimalad_toolkit::window::initialize;
use minimalad_toolkit::*;
use minimalad_view_monitor::*;

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

struct Shell {
    page: MonitorPage,
    telemetry: Telemetry,
    scroll: Option<f32>,
}

impl View for Shell {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        let mut area = ui.bounds();
        let c = ui.colors;
        ui.scene.fill(area, c.background);
        let bar = area.cut_top(32.0);
        ui.drag_area(bar);
        ui.caption_buttons(bar, ["Minimize", "Maximize", "Close"], true);
        if let Some(to) = self.scroll.take() {
            ui.scroll_to("monitor settings", to);
        }
        self.page.ui(ui, area.inset(20.0));
    }
    fn wake(&mut self) {
        self.page.wake();
    }
    fn visible(&mut self, visible: bool) {
        self.page.visible(visible);
    }
    fn presented(&mut self, frame: Frame) {
        self.telemetry.frame(frame);
    }
    fn destroyed(&mut self) {
        window::quit(0);
    }
}

fn sample_alerts() -> String {
    let now = Ticks::now();
    let names = [["cargo.exe", "rustc.exe", "node.exe"], ["devenv.exe", "MSBuild.exe", "dotnet.exe"]];
    let line = |i: usize| {
        let started = now.plus_seconds(-3000.0 * i as f64 - 400.0);
        let duration = 11.5 + i as f64 * 3.3;
        serde_json::to_string(&SpikeIncident {
            started_utc: started,
            ended_utc: started.plus_seconds(duration),
            duration_seconds: duration,
            peak_cpu_percent: 38.0 + i as f64 * 4.7,
            avg_cpu_percent: 31.0,
            top_processes: names[i % 2].iter().map(|n| format!("{n} ({}%)", 9 + i)).collect(),
            correlated_dev_processes: if i == 2 {
                vec![]
            } else {
                vec![names[i % 2][0].into(), names[i % 2][1].into()]
            },
        })
    };
    (0..7).rev().filter_map(|i| line(i).ok()).map(|l| l + "\n").collect()
}

/// Turns the wheel over the panel with messages; the real mouse stays where it is.
fn scroll_flyout(units: i32) {
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::*;
    let title = windows::core::HSTRING::from(minimalad_core::i18n::t("PerfFlyoutTitle"));
    // SAFETY: the strings live during the calls, and the window belongs to this thread.
    unsafe {
        let Ok(hwnd) = FindWindowW(windows::core::w!("MinimalAD.Window"), &title) else { return };
        for _ in 0..units / 120 {
            SendMessageW(hwnd, WM_MOUSEMOVE, Some(WPARAM(0)), Some(LPARAM(200 | 400 << 16)));
            SendMessageW(hwnd, WM_MOUSEWHEEL, Some(WPARAM((-120i32 as u16 as usize) << 16)), Some(LPARAM(0)));
        }
        SendMessageW(hwnd, windows::Win32::UI::Controls::WM_MOUSELEAVE, None, None);
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let begun = std::time::Instant::now();
    initialize();
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let option = |name: &str| arguments.iter().find_map(|a| a.strip_prefix(name).map(str::to_owned));
    let has = |name: &str| arguments.iter().any(|a| a == name);
    let what = arguments.first().map_or("strip", String::as_str).to_owned();
    arguments.iter().find_map(|a| Theme::from_name(a)).into_iter().for_each(theme::set_theme);
    if let Some(code) = arguments.iter().find(|a| ["en", "fr", "zh"].contains(&a.as_str())) {
        set_language(Language::from_code(code));
    }
    let seconds: u64 = arguments.iter().find_map(|a| a.parse().ok()).unwrap_or(20);

    let mut config = PerformanceMonitorConfig {
        placement_mode: match option("--place=").as_deref() {
            Some("taskbar") => TaskbarPlacementMode::TaskbarEmbedded,
            Some("tray") => TaskbarPlacementMode::TrayOnly,
            _ if what == "strip" => TaskbarPlacementMode::FloatingDocked,
            _ => TaskbarPlacementMode::TrayOnly,
        },
        display_mode: match option("--mode=").as_deref() {
            Some("Compact") => TaskbarDisplayMode::Compact,
            Some("Graph") => TaskbarDisplayMode::Graph,
            _ => TaskbarDisplayMode::Standard,
        },
        ..Default::default()
    };
    if has("--light") {
        config.theme_mode = PerfThemeMode::Light;
    } else if has("--dark") {
        config.theme_mode = PerfThemeMode::Dark;
    }
    if has("--all") {
        config.enabled_metrics = PerfMetricKind::ALL.to_vec();
    }
    if let Some(list) = option("--metrics=") {
        let wanted = |k: &PerfMetricKind| list.split(',').any(|code| code == k.code());
        config.enabled_metrics = PerfMetricKind::ALL.into_iter().filter(wanted).collect();
    }
    if let Some(ms) = option("--interval=").and_then(|t| t.parse().ok()) {
        config.refresh_interval_ms = ms;
    }
    if let Some(font) = option("--font=") {
        config.font_family = font;
    }
    let pair = |text: String, by: char| {
        let (a, b) = text.split_once(by)?;
        Some((a.parse::<i32>().ok()?, b.parse::<i32>().ok()?))
    };
    if let Some((x, y)) = option("--at=").and_then(|t| pair(t, ',')) {
        (config.floating_x, config.floating_y) = (Some(x), Some(y));
    }

    let log = std::env::temp_dir().join(format!("minimalad-ui-example-{}.jsonl", std::process::id()));
    if !has("--empty") {
        std::fs::write(&log, sample_alerts())?;
    }
    let autostart = Rc::new(Cell::new(false));
    let host = MonitorHost {
        save_config: Rc::new(|c| println!("save: {:?} {:?}", c.display_mode, c.placement_mode)),
        open_settings: Rc::new(|| println!("open settings")),
        open_main: Rc::new(|| println!("open main window")),
        tray_tip: Rc::new(|tip| println!("tip: {tip:?}")),
        notify: Rc::new(|title, text| println!("notify: {title}: {text}")),
        sampled: Rc::new(|| ()),
        autostart: Rc::new({
            let on = autostart.clone();
            move || on.get()
        }),
        set_autostart: Rc::new(move |on| {
            autostart.set(on);
            true
        }),
        save_overlay: Rc::new(|s| println!("overlay: {s:?}")),
    };
    let before = SelfSampler::new().sample(None);
    let monitor = Arc::new(Monitor::new(config, log.clone())?);
    let monitor_ui = MonitorUi::new(monitor.clone(), host)?;
    let mut _main = None;
    match what.as_str() {
        "flyout" => {
            monitor_ui.show_flyout(None);
            monitor_ui.pin_flyout(true);
        }
        "overlay" => monitor_ui.toggle_overlay(),
        "settings" => {
            let (w, h) = option("--size=").and_then(|t| pair(t, 'x')).unwrap_or((1040, 772));
            let view = Shell {
                page: monitor_ui.page(),
                telemetry: monitor_ui.telemetry(),
                scroll: option("--scroll=").and_then(|s| s.parse().ok()),
            };
            let size = Size { w: w as f32, h: h as f32 };
            let options = WindowOptions { title: "Monitor settings".into(), size, ..Default::default() };
            _main = Some(Window::open(options, Rc::new(RefCell::new(view)))?);
        }
        _ => {}
    }
    monitor_ui.telemetry().startup(begun.elapsed());

    let ui = UiHandle::current();
    if what == "flyout"
        && let Some(units) = option("--scroll=").and_then(|s| s.parse::<i32>().ok())
    {
        let ui = ui.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(4));
            ui.post(move || scroll_flyout(units));
        });
    }
    let measure = has("--measure");
    let watched = monitor.clone();
    std::thread::spawn(move || {
        if measure {
            let mut own = SelfSampler::new();
            // The start loads libraries and grows buffers, which is not the steady state.
            std::thread::sleep(Duration::from_secs(5));
            let first = own.sample(watched.sampling_cost());
            std::thread::sleep(Duration::from_secs(seconds));
            let last = own.sample(watched.sampling_cost());
            let mb = |v: Option<u64>| v.unwrap_or(0) as f64 / 1048576.0;
            println!(
                "process CPU {:?} %, sampling thread {:?} % of all cores; private {:.2} MB before, {:.2} -> {:.2} MB; \
                 private working set {:.2} MB; GPU {:.2} MB; handles {:?}, GDI {}, USER {}, threads {:?}",
                last.cpu_percent,
                last.collector_cpu_percent,
                mb(before.private_bytes),
                mb(first.private_bytes),
                mb(last.private_bytes),
                mb(last.private_working_set),
                mb(last.gpu_memory),
                last.handles,
                last.gdi_objects,
                last.user_objects,
                last.threads
            );
        } else {
            std::thread::sleep(Duration::from_secs(seconds));
        }
        ui.post(|| window::quit(0));
    });
    // Close to what a start in the shell looks like.
    defer(|| println!("ready"));
    println!("strips: {:?}", monitor_ui.strips());
    let code = run();
    println!("strips: {:?}", monitor_ui.strips());
    drop(monitor_ui);
    monitor.stop();
    let _ = std::fs::remove_file(log);
    std::process::exit(code);
}
