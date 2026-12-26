//! The performance panel that opens from the strip.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use minimalad_core::config::{PerfThemeMode, PerformanceMonitorConfig, parse_hex};
use minimalad_core::i18n::t;
use minimalad_core::tf;
use minimalad_core::time::Ticks;
use minimalad_performance::{DefenderMode, HistoryRange, ProcessEntry, Snapshot, SpikeIncident};
use minimalad_toolkit::charts::{ChartOptions, Series};
use minimalad_toolkit::dialogs::{FileQuery, save_file};
use minimalad_toolkit::theme::{Theme, palette_of};
use minimalad_toolkit::ui::NodeInfo;
use minimalad_toolkit::widgets::{CARD_RADIUS, SMALL, TITLE};
use minimalad_toolkit::window::{Kind, Place, monitor_at};
use minimalad_toolkit::*;
use minimalad_win32::shell;
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::UI::Input::KeyboardAndMouse::VK_ESCAPE;

use crate::Inner;
use crate::texts::*;

const WIDTH: f32 = 464.0;
/// Incidents in the panel. The settings page lists more.
const INCIDENTS: usize = 5;
const VALUE: TextStyle = TextStyle::size(17.0).weight(600).end();
const GAP: f32 = 8.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Sort {
    #[default]
    Cpu,
    Memory,
    Disk,
}

/// One line over the whole range, with a value per step and gaps where nothing was measured.
#[derive(Default)]
struct Curves {
    cpu: Vec<f32>,
    ram: Vec<f32>,
    gpu: Vec<f32>,
    defender: Vec<f32>,
    times: Vec<Ticks>,
    capacity: usize,
}

pub(crate) struct Flyout {
    inner: Weak<Inner>,
    window: Option<Window>,
    closed: Option<Instant>,
    pub pinned: bool,
    range: usize,
    sort: Sort,
    snapshot: Option<Rc<Snapshot>>,
    curves: Curves,
    incidents: Vec<SpikeIncident>,
    incident_revision: Option<u64>,
    loading: Task<Vec<SpikeIncident>>,
    clearing: Task<Result<(), String>>,
    exporting: Task<Result<PathBuf, String>>,
    notice: Option<String>,
    ask_clear: bool,
    /// A file picker is open, so losing the activation does not close the panel.
    hold: bool,
}

const RANGES: [HistoryRange; 4] =
    [HistoryRange::Seconds60, HistoryRange::Minutes5, HistoryRange::Minutes30, HistoryRange::Hours24];

/// Seconds of a range and between its points.
fn spacing(range: HistoryRange, interval_ms: i32) -> (f64, f64) {
    let sample = f64::from(interval_ms.max(250)) / 1000.0;
    match range {
        HistoryRange::Seconds60 => (60.0, sample),
        HistoryRange::Minutes5 => (300.0, sample),
        HistoryRange::Minutes30 => (1800.0, 10.0),
        HistoryRange::Hours24 => (86400.0, 60.0),
    }
}

impl Curves {
    fn load(inner: &Inner, range: HistoryRange) -> Self {
        let config = inner.config();
        let (mut seconds, step) = spacing(range, config.refresh_interval_ms);
        if range == HistoryRange::Hours24 {
            seconds = seconds.min(f64::from(config.history_retention_hours) * 3600.0);
        }
        let points = inner.monitor.history(range);
        let capacity = (seconds / step).round() as usize + 1;
        let mut curves = Self { capacity, ..Self::default() };
        let known = |v: f32| if v < 0.0 { f32::NAN } else { v };
        let mut last: Option<Ticks> = None;
        for p in points {
            // Asleep or locked: a gap as wide as the time that is missing.
            let missing = last.map_or(0.0, |l| p.time.seconds_since(l) / step - 1.0).round().max(0.0) as usize;
            for n in 0..missing.min(capacity) {
                curves.push(last.map_or(p.time, |l| l.plus_seconds(step * (n + 1) as f64)), [f32::NAN; 4]);
            }
            curves.push(p.time, [p.cpu, p.ram, p.gpu, p.defender_cpu].map(known));
            last = Some(p.time);
        }
        curves
    }

    fn push(&mut self, time: Ticks, [cpu, ram, gpu, defender]: [f32; 4]) {
        self.times.push(time);
        self.cpu.push(cpu);
        self.ram.push(ram);
        self.gpu.push(gpu);
        self.defender.push(defender);
    }
}

fn color(hex: &str) -> Color {
    Color::rgb(parse_hex(hex).unwrap_or(0x10B981))
}

impl Flyout {
    pub fn new(inner: Weak<Inner>) -> Self {
        Self {
            inner,
            window: None,
            closed: None,
            pinned: false,
            range: 0,
            sort: Sort::default(),
            snapshot: None,
            curves: Curves::default(),
            incidents: Vec::new(),
            incident_revision: None,
            loading: Task::default(),
            clearing: Task::default(),
            exporting: Task::default(),
            notice: None,
            ask_clear: false,
            hold: false,
        }
    }

    pub fn is_open(&self) -> bool {
        self.window.is_some()
    }

    pub fn window(&self) -> Option<Window> {
        self.window.clone()
    }

    /// The new values of the monitor.
    pub fn update(&mut self) {
        let Some(inner) = self.inner.upgrade().filter(|_| self.is_open()) else { return };
        self.snapshot = inner.snapshot();
        self.curves = Curves::load(&inner, RANGES[self.range]);
        let revision = inner.monitor.spike_revision();
        if self.incident_revision != Some(revision)
            && let Some(window) = &self.window
        {
            self.incident_revision = Some(revision);
            let monitor = inner.monitor.clone();
            self.loading.start(&window.waker(), move || monitor.recent_spikes(INCIDENTS));
        }
    }

    fn export(&mut self, owner: HWND) {
        self.hold = true;
        let inner = self.inner.clone();
        defer(move || {
            let path = pick_csv(owner, t("MonExportAlertsTitle"), "MinimalAD-DefenderAlerts");
            let Some(inner) = inner.upgrade() else { return };
            let mut flyout = inner.flyout.borrow_mut();
            flyout.hold = false;
            if let (Some(path), Some(window)) = (path, flyout.window.clone()) {
                let monitor = inner.monitor.clone();
                flyout.exporting.start(&window.waker(), move || export_incidents(&monitor.recent_spikes(1000), path));
            }
        });
    }
}

/// Asks for the name of a CSV file with the time in it.
pub(crate) fn pick_csv(owner: HWND, title: &str, name: &str) -> Option<PathBuf> {
    let file_name = format!("{name}-{}.csv", file_stamp(Ticks::now()));
    let query = FileQuery {
        title,
        filters: &[("CSV", "*.csv")],
        file_name: &file_name,
        extension: "csv",
        ..Default::default()
    };
    save_file(Some(owner), &query)
}

pub(crate) fn export_incidents(incidents: &[SpikeIncident], path: PathBuf) -> Result<PathBuf, String> {
    let mut text = String::from("\u{feff}StartedUtc,EndedUtc,DurationSeconds,PeakCpuPercent,AvgCpuPercent,");
    text.push_str("DevProcesses,TopProcesses\r\n");
    for i in incidents {
        let line = [
            i.started_utc.to_iso(),
            i.ended_utc.to_iso(),
            i.duration_seconds.to_string(),
            i.peak_cpu_percent.to_string(),
            i.avg_cpu_percent.to_string(),
            csv_field(&i.correlated_dev_processes.join("; ")),
            csv_field(&i.top_processes.join("; ")),
        ];
        text.push_str(&line.join(","));
        text.push_str("\r\n");
    }
    std::fs::write(&path, text).map(|()| path).map_err(|e| e.to_string())
}

/// Opens at the strip, or closes when it is open. `anchor` is an area on the screen.
pub(crate) fn toggle(inner: &Rc<Inner>, anchor: Option<RECT>) {
    let (open, just_closed) = {
        let flyout = inner.flyout.borrow();
        // The click on the strip took the activation from the panel, which closed it a moment ago.
        (flyout.is_open(), flyout.closed.is_some_and(|c| c.elapsed() < Duration::from_millis(220)))
    };
    if open {
        close(inner);
    } else if !just_closed {
        show(inner, anchor);
    }
}

pub(crate) fn show(inner: &Rc<Inner>, anchor: Option<RECT>) {
    let open = inner.flyout.borrow().window();
    if let Some(window) = open {
        return window.show();
    }
    let anchor = anchor.unwrap_or_else(|| {
        let (_, work, dpi) = monitor_at((0, 0));
        let px = |v: f32| (v * dpi / 96.0) as i32;
        let (left, top) = (work.right - px(220.0), work.bottom);
        RECT { left, top, right: left + px(200.0), bottom: top + px(40.0) }
    });
    let (place, height) = position(anchor);
    let options = WindowOptions {
        title: t("PerfFlyoutTitle").into(),
        kind: Kind::Popup,
        size: Size { w: WIDTH, h: height },
        place: Place::At(place.0, place.1),
        topmost: true,
        show: false,
        // The graphics device would cost about 40 MB for a window that changes once a second.
        software: true,
        opaque: true,
        ..Default::default()
    };
    let Ok(window) = Window::open(options, inner.flyout.clone()) else { return };
    inner.monitor.set_detail_open(true);
    {
        let mut flyout = inner.flyout.borrow_mut();
        flyout.window = Some(window.clone());
        flyout.update();
    }
    window.show();
    inner.monitor.refresh();
}

/// Above the anchor, or below it when the taskbar is at the top. Pixels, and the height in units.
fn position(anchor: RECT) -> ((i32, i32), f32) {
    let middle = (anchor.left + anchor.right) / 2;
    let (_, work, dpi) = monitor_at((middle, anchor.top));
    let px = |v: f32| (v * dpi / 96.0).round() as i32;
    let available = (work.bottom - work.top) as f32 * 96.0 / dpi;
    let height = (available - 24.0).clamp(480.0, 690.0);
    let (w, h, gap) = (px(WIDTH), px(height), px(8.0));
    let x = (middle - w / 2).clamp(work.left + gap, (work.right - w - gap).max(work.left + gap));
    let above = anchor.top.min(work.bottom) - h - gap;
    let y = if above >= work.top + gap { above } else { (anchor.bottom + gap).min(work.bottom - h - gap) };
    ((x, y.max(work.top)), height)
}

pub(crate) fn close(inner: &Rc<Inner>) {
    let window = {
        let mut flyout = inner.flyout.borrow_mut();
        let Some(window) = flyout.window.take() else { return };
        flyout.closed = Some(Instant::now());
        window
    };
    inner.monitor.set_detail_open(false);
    window.close();
    let mut flyout = inner.flyout.borrow_mut();
    flyout.snapshot = None;
    flyout.curves = Curves::default();
    flyout.incidents = Vec::new();
    flyout.incident_revision = None;
    flyout.notice = None;
    flyout.ask_clear = false;
    flyout.pinned = false;
}

fn close_later(inner: &Weak<Inner>) {
    let inner = inner.clone();
    defer(move || {
        if let Some(inner) = inner.upgrade() {
            close(&inner);
        }
    });
}

impl View for Flyout {
    fn wake(&mut self) {
        if let Some(found) = self.loading.poll() {
            self.incidents = found;
        }
        if let Some(done) = self.clearing.poll() {
            self.notice = done.err().map(|e| tf!("MonSaveFailedFmt", e));
            self.incident_revision = None;
            self.update();
        }
        if let Some(done) = self.exporting.poll() {
            self.notice = Some(match done {
                Ok(path) => tf!("MonSavedFmt", path.display().to_string()),
                Err(e) => tf!("MonSaveFailedFmt", e),
            });
        }
    }

    fn deactivated(&mut self, _: &Window) {
        if !self.pinned && !self.hold {
            close_later(&self.inner);
        }
    }

    fn close(&mut self, _: &Window) -> bool {
        close_later(&self.inner);
        false
    }

    fn presented(&mut self, frame: Frame) {
        if let Some(inner) = self.inner.upgrade() {
            inner.telemetry.frame(frame);
        }
    }

    fn ui(&mut self, ui: &mut Ui<'_>) {
        let Some(inner) = self.inner.upgrade() else { return };
        let config = inner.config();
        // The panel can have its own theme, like the strip.
        ui.colors = match config.theme_mode {
            _ if theme::is_high_contrast() => ui.colors,
            PerfThemeMode::Auto => ui.colors,
            PerfThemeMode::Light => palette_of(Theme::Light),
            PerfThemeMode::Dark => palette_of(Theme::Dark),
        };
        let all = ui.bounds();
        ui.scene.fill(all, ui.colors.background);
        let mut area = all.inset(14.0);
        self.header(ui, &inner, &mut area, &config);
        let foot = area.cut_bottom(32.0);
        area.cut_bottom(10.0);

        let snapshot = self.snapshot.clone();
        // The bar of the scroll area lies in the margin of the window.
        let body = rect(area.x, area.y, area.w + 12.0, area.h);
        ui.scroll("panel", body, |ui, place| {
            let mut y = Stack { x: area.x, y: place.y, w: area.w };
            match &snapshot {
                Some(s) => self.cards(ui, &mut y, s, &config),
                None if !config.enabled => {
                    ui.empty_state(rect(area.x, place.y, area.w, 200.0), icons::PULSE, t("MonPreviewOff"));
                    y.y += 200.0;
                }
                None => {
                    ui.loading(rect(area.x, place.y, area.w, 200.0), t("MonLoading"));
                    y.y += 200.0;
                }
            }
            y.y - place.y
        });

        let (left, right) = {
            let mut c = foot.columns(2, GAP);
            (c.next().unwrap_or(foot), c.next().unwrap_or(foot))
        };
        if ui.button("taskmgr", left, Some(icons::PULSE), t("PerfBtnTaskManager"), ButtonKind::Secondary).clicked {
            defer(open_task_manager);
        }
        if ui.button("settings", right, Some(icons::SETTINGS), t("PerfBtnOpenSettings"), ButtonKind::Secondary).clicked
        {
            self.open_settings();
        }

        if self.ask_clear {
            let prompt =
                Prompt::confirm(t("PerfBtnClearSpikes"), t("MonClearConfirm"), t("MonClear"), t("ShotSettingsCancel"))
                    .destructive();
            if let Some(answer) = ui.prompt("clear?", &prompt) {
                self.ask_clear = false;
                if answer == 0 {
                    let monitor = inner.monitor.clone();
                    self.clearing.start(ui.waker(), move || monitor.clear_spikes().map_err(|e| e.to_string()));
                }
            }
        } else if ui.take_key(|k| k.plain(VK_ESCAPE)) && !ui.is_menu_open("panel") {
            close_later(&self.inner);
        }
    }
}

pub(crate) fn open_task_manager() {
    shell::open("taskmgr.exe");
}

/// Where the next card goes.
struct Stack {
    x: f32,
    y: f32,
    w: f32,
}

impl Stack {
    /// A card with `height` units inside.
    fn card(&mut self, ui: &mut Ui<'_>, height: f32) -> Rect {
        let place = rect(self.x, self.y, self.w, height + 22.0);
        self.y = place.bottom() + GAP;
        card(ui, place)
    }
}

fn card(ui: &mut Ui<'_>, place: Rect) -> Rect {
    let (fill, border) = (ui.colors.card, ui.colors.card_border);
    let place = place.snapped(ui.scale);
    ui.scene.rounded(place, CARD_RADIUS - 2.0, fill, Some((1.0, border)));
    place.inset_xy(12.0, 11.0)
}

impl Flyout {
    fn open_settings(&self) {
        let inner = self.inner.clone();
        defer(move || {
            if let Some(inner) = inner.upgrade() {
                close(&inner);
                (inner.host.open_settings)();
            }
        });
    }

    fn header(&mut self, ui: &mut Ui<'_>, inner: &Rc<Inner>, area: &mut Rect, config: &PerformanceMonitorConfig) {
        let c = ui.colors;
        let mut head = area.cut_top(36.0);
        let button = |ui: &mut Ui<'_>, head: &mut Rect, id: &str, icon, name: &str, kind| {
            let place = head.cut_right(30.0).centered(30.0, 30.0);
            head.cut_right(4.0);
            ui.icon_button(id, place, icon, name, kind).clicked
        };
        if button(ui, &mut head, "close", icons::CLOSE, t("ShotClose"), ButtonKind::Subtle) {
            close_later(&self.inner);
        }
        let (icon, kind) =
            if self.pinned { (icons::PINNED, ButtonKind::Primary) } else { (icons::PIN, ButtonKind::Subtle) };
        let name = if self.pinned { t("MonUnpin") } else { t("PerfFlyoutPinTip") };
        if button(ui, &mut head, "pin", icon, name, kind) {
            self.pinned = !self.pinned;
        }
        head.cut_right(4.0);
        ui.label(head.cut_top(20.0), t("PerfFlyoutTitle"), TITLE, c.text);
        let now = or_missing(self.snapshot.as_ref(), |s| clock(s.time));
        let line = format!("{now}  •  {} ms", config.refresh_interval_ms);
        ui.label(head, line, SMALL, c.text_secondary);
        area.cut_top(8.0);
        let ranges = [t("MonRange60s"), t("MonRange5m"), t("MonRange30m"), t("MonRange24h")];
        if let Some(chosen) = ui.segmented("range", area.cut_top(30.0), t("MonRange"), &ranges, self.range) {
            self.range = chosen;
            self.curves = Curves::load(inner, RANGES[chosen]);
        }
        area.cut_top(10.0);
        if let Some(notice) = self.notice.clone() {
            let h = ui.notice(rect(area.x, area.y, area.w, 0.0), icons::INFO, &notice, c.info, c.info_text);
            area.cut_top(h + 8.0);
        }
    }

    fn chart(&self, ui: &mut Ui<'_>, area: Rect, name: &str, values: &[f32], max: f32, line: Color) {
        let paper = ui.colors.background;
        ui.scene.rounded(area, 6.0, paper, None);
        let times = &self.curves.times;
        let time = |ago: usize| {
            let at = times.len().checked_sub(ago + 1).map(|i| times[i]);
            or_missing(at, clock)
        };
        let format = |v: f32| percent(v.into(), 1);
        let options = ChartOptions {
            max: Some(max),
            capacity: self.curves.capacity,
            format: &format,
            time: Some(&time),
            ..Default::default()
        };
        ui.line_chart(area.inset_xy(3.0, 4.0), &[Series { name, color: line, values }], &options);
    }

    fn cards(&mut self, ui: &mut Ui<'_>, y: &mut Stack, s: &Snapshot, config: &PerformanceMonitorConfig) {
        let c = ui.colors;
        let level = |v: f64| color(config.general_color(v));
        let secondary = SMALL.wrapped();

        // Processor.
        let columns = s.cores.len().clamp(1, if s.cores.len() > 16 { 5 } else { 4 });
        let rows = s.cores.len().div_ceil(columns);
        let cores_height = if rows > 0 { 24.0 + rows as f32 * 25.0 } else { 0.0 };
        let mut inside = y.card(ui, 24.0 + 6.0 + 50.0 + cores_height);
        let mut head = inside.cut_top(24.0);
        ui.label(head.cut_left(44.0), "CPU", TITLE, c.text);
        ui.label(head.cut_right(80.0), percent(s.cpu_percent, 1), VALUE, legible(level(s.cpu_percent), c.card));
        let clock_speed = or_missing(s.cpu_mhz, |v| format!("{} GHz", number(v / 1000.0, 2)));
        ui.label(head, format!("{clock_speed}  •  {}", celsius(s.cpu_temperature)), SMALL, c.text_secondary);
        inside.cut_top(6.0);
        self.chart(ui, inside.cut_top(50.0), "CPU", &self.curves.cpu, 100.0, level(s.cpu_percent));
        if rows > 0 {
            inside.cut_top(6.0);
            ui.label(inside.cut_top(18.0), t("PerfPerCoreTitle"), SMALL, c.text_secondary);
            for (i, share) in s.cores.iter().enumerate() {
                let cell = inside.columns(columns, 12.0).nth(i % columns).unwrap_or(inside);
                let mut cell = rect(cell.x, inside.y + (i / columns) as f32 * 25.0, cell.w, 25.0);
                let line = cell.cut_top(17.0);
                let small = TextStyle::size(11.0);
                ui.label(line, format!("C{i}"), small, c.text_muted);
                ui.label(line, percent((*share).into(), 0), small.end(), c.text);
                let bar = rect(cell.x, cell.y, cell.w, 4.0);
                ui.scene.rounded(bar, 2.0, c.track, None);
                let filled = cell.w * (share / 100.0).clamp(0.0, 1.0);
                if filled >= 1.0 {
                    ui.scene.rounded(rect(bar.x, bar.y, filled, 4.0), 2.0, level((*share).into()), None);
                }
            }
        }

        // Memory and graphics.
        let half = (y.w - GAP) / 2.0;
        let text_width = half - 24.0;
        let ram = format!("{} / {}", number(s.ram_used_gb, 1), gigabytes(s.ram_total_gb));
        let video = match (s.gpu_memory_percent, s.gpu_memory_used_mb, s.gpu_memory_total_mb) {
            (Some(p), Some(used), Some(total)) => {
                format!("VRAM {} ({})", percent(p, 0), megabytes_of(used, total))
            }
            (_, Some(used), _) => format!("VRAM {}", megabytes(used)),
            _ => format!("VRAM {MISSING}"),
        };
        let gpu = format!("{video}  •  {}", celsius(s.gpu_temperature));
        let text_height = [&ram, &gpu].iter().map(|t| ui.measure(t, &secondary, text_width).h).fold(0.0, f32::max);
        let height = 24.0 + 4.0 + text_height + 6.0 + 44.0;
        let top = y.y;
        for (i, (name, share, detail, values)) in
            [("RAM", Some(s.ram_percent), &ram, &self.curves.ram), ("GPU", s.gpu_percent, &gpu, &self.curves.gpu)]
                .into_iter()
                .enumerate()
        {
            let place = rect(y.x + (half + GAP) * i as f32, top, half, height + 22.0);
            let mut inside = card(ui, place);
            let head = inside.cut_top(24.0);
            ui.label(head, name, TITLE, c.text);
            let shade = share.map_or(c.text_muted, |v| legible(level(v), c.card));
            ui.label(head, or_missing(share, |v| percent(v, 1)), VALUE, shade);
            inside.cut_top(4.0);
            let text = inside.cut_top(text_height);
            ui.paragraph(text, detail, SMALL, c.text_secondary);
            if let (1, Some(name)) = (i, &s.gpu_name) {
                ui.tooltip("gpu name", rect(place.x, place.y, place.w, 60.0), &**name);
            }
            inside.cut_top(6.0);
            self.chart(ui, inside.cut_top(44.0), name, values, 100.0, level(share.unwrap_or(0.0)));
        }
        y.y = top + height + 22.0 + GAP;

        // Drives and network.
        let drive = tf!(
            "MonReadWriteFmt",
            or_missing(s.disk_read_bytes_per_second, rate),
            or_missing(s.disk_write_bytes_per_second, rate)
        );
        let drive = format!("{drive}\n{}", tf!("MonDriveTemperatureFmt", celsius(s.system_drive_temperature)));
        let net = format!(
            "↓ {}   ↑ {}",
            or_missing(s.net_down_bytes_per_second, rate),
            or_missing(s.net_up_bytes_per_second, rate)
        );
        let height = [&drive, &net].iter().map(|t| ui.measure(t, &secondary, text_width).h).fold(0.0, f32::max);
        let inside = y.card(ui, 22.0 + height);
        for (mut place, (name, text)) in inside.columns(2, 32.0).zip([(t("MonDrive"), &drive), (t("MonNetwork"), &net)])
        {
            ui.label(place.cut_top(22.0), name, TITLE, c.text);
            ui.paragraph(place, text, SMALL, c.text_secondary);
        }

        self.defender(ui, y, s, config);

        // MinimalAD itself.
        let part = |p: Option<minimalad_performance::ProcessUse>| or_missing(p, |p| megabytes(p.memory_mb));
        let own = tf!(
            "MonOwnUseFmt",
            percent(s.minimalad_cpu(), 2),
            megabytes(s.minimalad_memory_mb()),
            part(s.minimalad_ui),
            part(s.minimalad_service)
        );
        let h = ui.measure(&own, &secondary, y.w - 24.0).h;
        let mut inside = y.card(ui, 22.0 + h);
        ui.label(inside.cut_top(22.0), "MinimalAD", TITLE, c.text);
        ui.paragraph(inside, &own, SMALL, c.text_secondary);

        self.processes(ui, y, s, config);
        self.log(ui, y);
        y.y -= GAP;
    }

    fn defender(&mut self, ui: &mut Ui<'_>, y: &mut Stack, s: &Snapshot, config: &PerformanceMonitorConfig) {
        let c = ui.colors;
        let now = match &s.defender {
            Some(d) => format!(
                "CPU {}  •  RAM {}  •  {}",
                percent(d.cpu_percent, 1),
                megabytes(d.memory_mb),
                tf!("MonReadWriteFmt", rate(d.read_bytes_per_second), rate(d.write_bytes_per_second))
            ),
            None => t("PerfDefNotRunning").into(),
        };
        let day = tf!("PerfDef24hFmt", s.defender_average_24h, s.defender_peak_24h);
        let last = match self.incidents.first() {
            None => {
                tf!("PerfDefNoSpikesFmt", config.defender_alert_cpu_threshold, config.defender_alert_duration_seconds)
            }
            Some(i) => {
                let tools = &i.correlated_dev_processes;
                let tools = if tools.is_empty() {
                    t("PerfDefNoDevCorr").to_owned()
                } else {
                    tools.iter().take(3).map(String::as_str).collect::<Vec<_>>().join(", ")
                };
                tf!("PerfDefLastSpikeFmt", clock(i.started_utc), i.duration_seconds, i.peak_cpu_percent, tools)
            }
        };
        let w = y.w - 24.0;
        let heights = [&now, &day, &last].map(|t| ui.measure(t, &SMALL.wrapped(), w).h);
        let mut inside = y.card(ui, 26.0 + heights.iter().sum::<f32>() + 4.0 + 6.0 + 44.0 + 6.0);
        let mut head = inside.cut_top(26.0);
        let (mode, fill, ink) = match s.defender_mode {
            DefenderMode::Active => (t("MonDefenderActive"), c.ok, c.ok_text),
            DefenderMode::Passive => (t("MonDefenderPassive"), c.info, c.info_text),
            DefenderMode::Disabled => (t("MonDefenderDisabled"), c.warn, c.warn_text),
            DefenderMode::Unknown => (t("MonDefenderUnknown"), c.neutral, c.neutral_text),
        };
        let real_time = match s.defender_real_time {
            Some(true) => t("MonRealTimeOn"),
            Some(false) => t("MonRealTimeOff"),
            None => t("MonRealTimeUnknown"),
        };
        let badge = format!("{mode}  •  {real_time}");
        let badge_width = ui.measure(&badge, &TextStyle::size(11.5).weight(600), 0.0).w + 18.0;
        let place = head.cut_right(badge_width.min(head.w * 0.68));
        ui.badge(rect(place.x, place.y, place.w, 20.0), &badge, fill, ink);
        head.cut_right(8.0);
        ui.label(rect(head.x, head.y, head.w, 20.0), "Microsoft Defender", TITLE, c.text);
        ui.paragraph(inside.cut_top(heights[0]), &now, SMALL, c.text);
        inside.cut_top(4.0);
        ui.paragraph(inside.cut_top(heights[1]), &day, SMALL, c.text_secondary);
        inside.cut_top(6.0);
        let line = color(config.defender_color(s.defender_cpu()));
        self.chart(ui, inside.cut_top(44.0), "Defender", &self.curves.defender, 50.0, line);
        inside.cut_top(6.0);
        ui.paragraph(inside, &last, SMALL, c.text_secondary);
    }

    fn processes(&mut self, ui: &mut Ui<'_>, y: &mut Stack, s: &Snapshot, config: &PerformanceMonitorConfig) {
        let c = ui.colors;
        let list: &[ProcessEntry] = match self.sort {
            Sort::Cpu => &s.top_cpu,
            Sort::Memory => &s.top_memory,
            Sort::Disk => &s.top_disk,
        };
        const ROW: f32 = 24.0;
        let mut inside = y.card(ui, 24.0 + 30.0 + ROW * list.len().max(3) as f32);
        ui.label(inside.cut_top(24.0), t("PerfTopProcsTitle"), TITLE, c.text);
        let columns = |line: Rect| {
            let mut line = line;
            let disk = line.cut_right(76.0);
            let memory = line.cut_right(82.0);
            let cpu = line.cut_right(66.0);
            (line, cpu, memory, disk)
        };
        let (_, cpu, memory, disk) = columns(inside.cut_top(28.0));
        for (place, name, sort) in
            [(cpu, "CPU", Sort::Cpu), (memory, "RAM", Sort::Memory), (disk, t("MonDiskColumn"), Sort::Disk)]
        {
            let on = self.sort == sort;
            let place = rect(place.x + 4.0, place.y + 2.0, place.w - 4.0, 22.0);
            let id = Id::new("sort").with(name);
            let info = NodeInfo::new(Role::RadioButton, tf!("MonSortByFmt", name)).selected(on).group("sort");
            let r = ui.interact(id, place, info);
            if on || r.hovered {
                ui.scene.rounded(place, 6.0, if on { c.selected } else { c.hover }, None);
            }
            let style = if on { SMALL.weight(600).end() } else { SMALL.end() };
            let ink = if on { c.selected_text } else { c.text_secondary };
            ui.scene.text(rect(place.x, place.y, place.w - 6.0, place.h), name, style, ink);
            ui.focus_ring(&r, 6.0);
            if r.clicked {
                self.sort = sort;
            }
        }
        inside.cut_top(2.0);
        if list.is_empty() {
            ui.loading(inside, t("MonLoading"));
        }
        for p in list {
            let line = inside.cut_top(ROW);
            if ui.is_hovered(line) {
                ui.scene.rounded(line.inset_xy(-6.0, 0.0), 4.0, c.hover, None);
            }
            ui.track_mouse(line);
            let (mut name, cpu, memory, disk) = columns(line);
            let style = SMALL.end();
            let u = &p.usage;
            let level = if p.name.eq_ignore_ascii_case("MsMpEng.exe") {
                config.defender_color(u.cpu_percent)
            } else {
                config.general_color(u.cpu_percent)
            };
            let inner = |r: Rect| rect(r.x, r.y, r.w - 6.0, r.h);
            ui.label(inner(cpu), percent(u.cpu_percent, 1), style, legible(color(level), c.card));
            ui.label(inner(memory), megabytes(u.memory_mb), style, c.text_secondary);
            let bytes = p.disk_bytes_per_second();
            let text = if bytes > 0.0 { rate(bytes) } else { "0".into() };
            ui.label(inner(disk), text, style, c.text_secondary);
            if p.is_dev_tool {
                let badge = name.cut_right(40.0);
                ui.badge(rect(badge.x, badge.y + 4.0, badge.w, 16.0), "DEV", c.info, c.info_text);
                name.cut_right(4.0);
            }
            ui.label(name, &p.name, SMALL, c.text);
        }
    }

    fn log(&mut self, ui: &mut Ui<'_>, y: &mut Stack) {
        let c = ui.colors;
        let rows = if self.incidents.is_empty() { 28.0 } else { 38.0 * self.incidents.len() as f32 };
        let mut inside = y.card(ui, 34.0 + rows);
        let mut head = inside.cut_top(28.0);
        inside.cut_top(6.0);
        ui.enabled(!self.incidents.is_empty(), |ui| {
            let place = head.cut_right(28.0);
            if ui.icon_button("clear", place, icons::TRASH, t("PerfBtnClearSpikes"), ButtonKind::Subtle).clicked {
                self.ask_clear = true;
            }
            let place = head.cut_right(28.0);
            if ui.icon_button("export", place, icons::EXPORT, t("MonExportAlertsTitle"), ButtonKind::Subtle).clicked {
                self.export(ui.hwnd());
            }
        });
        ui.label(head, t("MonAlertLog"), TITLE, c.text);
        if self.incidents.is_empty() {
            return ui.label(inside, t("MonNoAlerts"), SMALL, c.text_secondary);
        }
        for i in &self.incidents {
            let mut row = inside.cut_top(38.0);
            let mut top = row.cut_top(18.0);
            let value = format!("{}  •  {} s", percent(i.peak_cpu_percent, 1), number(i.duration_seconds, 1));
            ui.label(top.cut_right(130.0), value, SMALL.weight(600).end(), c.text);
            ui.label(top, date_time(i.started_utc), SMALL, c.text);
            let programs = if i.correlated_dev_processes.is_empty() {
                i.top_processes.join(", ")
            } else {
                i.correlated_dev_processes.join(", ")
            };
            let style = TextStyle::size(11.5);
            ui.label(
                rect(row.x, row.y, row.w, 16.0),
                if programs.is_empty() { "-" } else { &programs },
                style,
                c.text_muted,
            );
        }
    }
}

/// The view is shared between windows: each time the panel opens it gets a new one.
pub(crate) type SharedFlyout = Rc<RefCell<Flyout>>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opens_above_the_strip_and_inside_the_screen() {
        window::initialize();
        let (_, work, dpi) = monitor_at((0, 0));
        let anchor = RECT { left: work.right - 60, top: work.bottom, right: work.right, bottom: work.bottom + 40 };
        let ((x, y), height) = position(anchor);
        let px = |v: f32| (v * dpi / 96.0).round() as i32;
        assert!(x + px(WIDTH) <= work.right && y >= work.top && y + px(height) <= work.bottom);
        // A taskbar at the top: below it.
        let anchor = RECT { left: 100, top: work.top, right: 300, bottom: work.top + 40 };
        assert!(position(anchor).0.1 >= work.top + 40 || height > 600.0);
    }

    #[test]
    fn exports_incidents() {
        let incident = SpikeIncident {
            started_utc: Ticks::now(),
            ended_utc: Ticks::now(),
            duration_seconds: 12.5,
            peak_cpu_percent: 61.0,
            avg_cpu_percent: 44.0,
            top_processes: vec!["a.exe (3%)".into(), "b,c.exe".into()],
            correlated_dev_processes: vec!["cargo.exe".into()],
        };
        let path = std::env::temp_dir().join(format!("minimalad-incidents-{}.csv", std::process::id()));
        export_incidents(&[incident], path.clone()).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        std::fs::remove_file(path).unwrap();
        let line = text.lines().nth(1).unwrap();
        assert!(line.contains(",12.5,61,44,cargo.exe,\"a.exe (3%); b,c.exe\""), "{line}");
    }
}
