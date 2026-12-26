//! The developer overlay: what this program itself uses, live, with peaks and a comparison with a saved record.
//! While it is off there is no window, no thread, no timer and no counting.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::path::Path;
use std::rc::{Rc, Weak};
use std::sync::mpsc::{RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use minimalad_core::i18n::t;
use minimalad_core::tf;
use minimalad_core::time::Ticks;
use minimalad_performance::Monitor;
use minimalad_performance::self_metrics::{SelfRecord, SelfSampler};
use minimalad_toolkit::charts::{ChartOptions, Series, nice_maximum};
use minimalad_toolkit::dialogs::{FileQuery, open_file, save_file};
use minimalad_toolkit::tray::{NativeItem, native_menu};
use minimalad_toolkit::widgets::{SMALL, TITLE};
use minimalad_toolkit::window::{Kind, monitor_at};
use minimalad_toolkit::*;
use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::{LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::WM_EXITSIZEMOVE;

use crate::Inner;
use crate::taskbar::keep_on_screen;
use crate::telemetry::{Telemetry, allocations};
use crate::texts::{MISSING, file_stamp, megabytes, number, percent, rate};

const INTERVAL: Duration = Duration::from_secs(1);
/// One hour.
const RECORDS: usize = 3600;
/// Seconds in the curves.
const CURVE: usize = 120;
const ROW: f32 = 20.0;
const HEAD: f32 = 36.0;
const CURVES: f32 = 62.0;
/// A record of a day is about 40 MB. Anything larger is not one.
const LARGEST_FILE: u64 = 64 * 1024 * 1024;

/// Kept by the application, see [`crate::MonitorHost::save_overlay`].
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct OverlaySettings {
    pub x: Option<i32>,
    pub y: Option<i32>,
    /// 30 to 100 percent.
    pub opacity: u8,
    pub topmost: bool,
    pub collapsed: bool,
}

impl Default for OverlaySettings {
    fn default() -> Self {
        Self { x: None, y: None, opacity: 92, topmost: true, collapsed: false }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Record {
    #[serde(flatten)]
    pub own: SelfRecord,
    /// Pictures shown in the last second. 0 is the normal state of an idle program.
    pub fps: Option<f64>,
    pub frame_ms: Option<f64>,
    pub render_ms: Option<f64>,
    pub allocations_per_second: Option<f64>,
    pub startup_ms: Option<f64>,
    pub ipc_ms: Option<f64>,
    pub workers: Option<u32>,
}

/// The file format of the JSON export, which is also what a comparison reads.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Recording {
    pub product: String,
    pub version: String,
    pub saved: Ticks,
    pub records: Vec<Record>,
}

#[derive(Clone, Copy)]
enum Unit {
    Percent,
    Bytes,
    Count,
    Milliseconds,
    BytesPerSecond,
}

impl Unit {
    fn text(self, v: f64) -> String {
        match self {
            Unit::Percent => percent(v, 2),
            Unit::Bytes => megabytes(v / (1024.0 * 1024.0)),
            Unit::Count => number(v, 0),
            Unit::Milliseconds => format!("{} ms", number(v, if v < 10.0 { 2 } else { 0 })),
            Unit::BytesPerSecond => rate(v),
        }
    }
}

struct Metric {
    /// Translation key, and column name in the CSV file.
    key: &'static str,
    column: &'static str,
    unit: Unit,
    read: fn(&Record) -> Option<f64>,
}

const fn metric(key: &'static str, column: &'static str, unit: Unit, read: fn(&Record) -> Option<f64>) -> Metric {
    Metric { key, column, unit, read }
}

const METRICS: [Metric; 21] = [
    metric("MonDevCpu", "CpuPercent", Unit::Percent, |r| r.own.cpu_percent),
    metric("MonDevSampling", "SamplingCpuPercent", Unit::Percent, |r| r.own.collector_cpu_percent),
    metric("MonDevPrivate", "PrivateBytes", Unit::Bytes, |r| r.own.private_bytes.map(|v| v as f64)),
    metric("MonDevWorkingSet", "WorkingSet", Unit::Bytes, |r| r.own.working_set.map(|v| v as f64)),
    metric("MonDevPrivateWs", "PrivateWorkingSet", Unit::Bytes, |r| r.own.private_working_set.map(|v| v as f64)),
    metric("MonDevPeakPrivate", "PeakPrivateBytes", Unit::Bytes, |r| r.own.peak_private_bytes.map(|v| v as f64)),
    metric("MonDevPeakWs", "PeakWorkingSet", Unit::Bytes, |r| r.own.peak_working_set.map(|v| v as f64)),
    metric("MonDevGpuMemory", "GpuMemory", Unit::Bytes, |r| r.own.gpu_memory.map(|v| v as f64)),
    metric("MonDevThreads", "Threads", Unit::Count, |r| r.own.threads.map(f64::from)),
    metric("MonDevWorkers", "ActiveWorkers", Unit::Count, |r| r.workers.map(f64::from)),
    metric("MonDevHandles", "Handles", Unit::Count, |r| r.own.handles.map(f64::from)),
    metric("MonDevGdi", "GdiObjects", Unit::Count, |r| Some(r.own.gdi_objects.into())),
    metric("MonDevUser", "UserObjects", Unit::Count, |r| Some(r.own.user_objects.into())),
    metric("MonDevFps", "Fps", Unit::Count, |r| r.fps),
    metric("MonDevFrame", "FrameMs", Unit::Milliseconds, |r| r.frame_ms),
    metric("MonDevRender", "RenderMs", Unit::Milliseconds, |r| r.render_ms),
    metric("MonDevRead", "ReadBytesPerSec", Unit::BytesPerSecond, |r| r.own.read_bytes_per_second),
    metric("MonDevWrite", "WriteBytesPerSec", Unit::BytesPerSecond, |r| r.own.write_bytes_per_second),
    metric("MonDevAllocations", "AllocationsPerSec", Unit::Count, |r| r.allocations_per_second),
    metric("MonDevStartup", "StartupMs", Unit::Milliseconds, |r| r.startup_ms),
    metric("MonDevIpc", "IpcMs", Unit::Milliseconds, |r| r.ipc_ms),
];

/// Averages of a saved record.
struct Comparison {
    version: String,
    averages: [Option<f64>; METRICS.len()],
}

impl Recording {
    fn averages(&self) -> [Option<f64>; METRICS.len()] {
        std::array::from_fn(|i| {
            let (sum, n) =
                self.records.iter().filter_map(METRICS[i].read).fold((0.0, 0), |(sum, n), v| (sum + v, n + 1));
            (n > 0).then(|| sum / f64::from(n))
        })
    }

    pub fn load(path: &Path) -> Option<Self> {
        if std::fs::metadata(path).ok()?.len() > LARGEST_FILE {
            return None;
        }
        let found: Self = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
        (!found.records.is_empty()).then_some(found)
    }

    pub fn save_json(&self, path: &Path) -> std::io::Result<()> {
        std::fs::write(path, serde_json::to_vec(self)?)
    }

    pub fn save_csv(&self, path: &Path) -> std::io::Result<()> {
        let mut text = String::from("TimestampUtc");
        for m in &METRICS {
            text.push(',');
            text.push_str(m.column);
        }
        text.push_str("\r\n");
        for r in &self.records {
            text.push_str(&r.own.time.to_iso());
            for m in &METRICS {
                text.push(',');
                if let Some(v) = (m.read)(r) {
                    text.push_str(&v.to_string());
                }
            }
            text.push_str("\r\n");
        }
        std::fs::write(path, text)
    }
}

type Records = Arc<Mutex<VecDeque<Record>>>;

/// Takes a record each second on its own thread. Dropping it ends the thread.
struct Recorder {
    records: Records,
    _stop: Sender<()>,
}

impl Recorder {
    fn start(monitor: Arc<Monitor>, telemetry: Telemetry, waker: Waker) -> std::io::Result<Self> {
        let records = Records::default();
        let (stop, stopped) = channel::<()>();
        let shared = records.clone();
        std::thread::Builder::new().name("overlay".into()).spawn(move || {
            let mut sampler = SelfSampler::new();
            sampler.sample(monitor.sampling_cost());
            let mut allocated = allocations();
            while stopped.recv_timeout(INTERVAL) == Err(RecvTimeoutError::Timeout) {
                let own = sampler.sample(monitor.sampling_cost());
                let read = telemetry.take();
                let now = allocations();
                let record = Record {
                    own,
                    fps: Some(read.frames as f64 / INTERVAL.as_secs_f64()),
                    frame_ms: read.frame_ms,
                    render_ms: read.render_ms,
                    allocations_per_second: now.zip(allocated).map(|(a, b)| a.saturating_sub(b) as f64),
                    startup_ms: read.startup_ms,
                    ipc_ms: read.ipc_ms,
                    workers: Some(minimalad_toolkit::executor::running_tasks() as u32),
                };
                allocated = now;
                let mut records = shared.lock().unwrap_or_else(|e| e.into_inner());
                if records.len() == RECORDS {
                    records.pop_front();
                }
                records.push_back(record);
                drop(records);
                waker.wake();
            }
        })?;
        Ok(Self { records, _stop: stop })
    }
}

pub(crate) struct Overlay {
    inner: Weak<Inner>,
    settings: OverlaySettings,
    recorder: Option<Recorder>,
    now: Option<Record>,
    /// CPU, private memory and frame time.
    curves: [Vec<f32>; 3],
    peaks: [Option<f64>; METRICS.len()],
    comparison: Option<Comparison>,
    notice: Option<String>,
}

#[derive(Clone, Copy)]
enum Action {
    Topmost,
    Collapse,
    Opacity(u8),
    Corner(usize),
    Csv,
    Json,
    Compare,
    StopComparing,
    ResetPeaks,
    Close,
}

impl Overlay {
    pub fn open(inner: &Rc<Inner>, settings: OverlaySettings) -> Option<(Window, Rc<RefCell<Self>>)> {
        let view = Rc::new(RefCell::new(Self {
            inner: Rc::downgrade(inner),
            settings,
            recorder: None,
            now: None,
            curves: Default::default(),
            peaks: Default::default(),
            comparison: None,
            notice: None,
        }));
        let options = WindowOptions {
            title: t("MonDevTitle").into(),
            kind: Kind::Overlay,
            size: view.borrow().size(),
            topmost: settings.topmost,
            software: true,
            show: false,
            ..Default::default()
        };
        let window = Window::open(options, view.clone()).ok()?;
        inner.telemetry.set_on(true);
        let recorder = Recorder::start(inner.monitor.clone(), inner.telemetry.clone(), window.waker());
        view.borrow_mut().recorder = recorder.ok();
        match (settings.x, settings.y) {
            (Some(x), Some(y)) => {
                let r = window.bounds();
                let (x, y) = keep_on_screen(x, y, r.right - r.left, r.bottom - r.top);
                window.move_to(x, y);
            }
            _ => to_corner(&window, 1),
        }
        window.set_opacity((u32::from(settings.opacity.clamp(30, 100)) * 255 / 100) as u8);
        window.show();
        Some((window, view))
    }

    fn size(&self) -> Size {
        if self.settings.collapsed {
            return Size { w: 330.0, h: HEAD + 28.0 };
        }
        let notice = if self.notice.is_some() { 24.0 } else { 0.0 };
        let table = ROW * (METRICS.len() + 1) as f32;
        Size { w: if self.comparison.is_some() { 560.0 } else { 390.0 }, h: HEAD + CURVES + table + notice + 20.0 }
    }

    fn recording(&self) -> Recording {
        let records = self.recorder.as_ref().map(|r| r.records.lock().unwrap_or_else(|e| e.into_inner()));
        Recording {
            product: "MinimalAD Rust Native".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            saved: Ticks::now(),
            records: records.map(|r| r.iter().copied().collect()).unwrap_or_default(),
        }
    }

    fn menu(&self) -> (Vec<NativeItem>, Vec<Action>) {
        let mut actions = Vec::new();
        let mut item = |action, key: &str| {
            actions.push(action);
            NativeItem::new(actions.len() as u32, t(key))
        };
        let s = &self.settings;
        let mut items = vec![
            item(Action::Topmost, "MonDevTopmost").checked(s.topmost),
            item(Action::Collapse, "MonDevCollapse").checked(s.collapsed),
        ];
        let corners = ["MonDevTopLeft", "MonDevTopRight", "MonDevBottomLeft", "MonDevBottomRight"];
        let corners = corners.iter().enumerate().map(|(i, key)| item(Action::Corner(i), key)).collect();
        items.push(NativeItem::Submenu { text: t("MonDevPosition").into(), items: corners });
        items.push(NativeItem::Separator);
        items.push(item(Action::ResetPeaks, "MonDevResetPeaks"));
        items.push(item(Action::Csv, "MonDevExportCsv"));
        items.push(item(Action::Json, "MonDevExportJson"));
        items.push(item(Action::Compare, "MonDevCompare"));
        items.push(item(Action::StopComparing, "MonDevStopComparing").enabled(self.comparison.is_some()));
        items.push(NativeItem::Separator);
        let close = item(Action::Close, "ShotClose");
        let opacity = [100, 85, 70, 50].map(|o| {
            actions.push(Action::Opacity(o));
            NativeItem::new(actions.len() as u32, percent(o.into(), 0)).checked(s.opacity == o)
        });
        items.insert(3, NativeItem::Submenu { text: t("MonDevOpacity").into(), items: opacity.into() });
        items.push(close);
        (items, actions)
    }
}

fn to_corner(window: &Window, corner: usize) {
    let r = window.bounds();
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    let (_, work, dpi) = monitor_at(((r.left + r.right) / 2, (r.top + r.bottom) / 2));
    let gap = (16.0 * dpi / 96.0) as i32;
    let x = if corner.is_multiple_of(2) { work.left + gap } else { work.right - w - gap };
    let y = if corner < 2 { work.top + gap } else { work.bottom - h - gap };
    window.move_to(x.max(work.left), y.max(work.top));
}

/// Runs outside of `ui`, because menus and file pickers have their own message loops.
fn run(inner: &Rc<Inner>, action: Action) {
    let Some((window, view)) = inner.overlay() else { return };
    let owner = Some(window.hwnd());
    let mut settings = view.borrow().settings;
    match action {
        Action::Close => return inner.set_overlay(false),
        Action::Topmost => {
            settings.topmost = !settings.topmost;
            window.set_topmost(settings.topmost);
        }
        Action::Opacity(o) => {
            settings.opacity = o;
            window.set_opacity((u32::from(o) * 255 / 100) as u8);
        }
        Action::Collapse => settings.collapsed = !settings.collapsed,
        Action::Corner(corner) => {
            to_corner(&window, corner);
            let r = window.bounds();
            (settings.x, settings.y) = (Some(r.left), Some(r.top));
        }
        Action::ResetPeaks => view.borrow_mut().peaks = Default::default(),
        Action::StopComparing => view.borrow_mut().comparison = None,
        Action::Csv | Action::Json => {
            let extension = if matches!(action, Action::Csv) { "csv" } else { "json" };
            let name = format!("MinimalAD-Overlay-{}.{extension}", file_stamp(Ticks::now()));
            let pattern = format!("*.{extension}");
            let filters = [(if extension == "csv" { "CSV" } else { "JSON" }, &*pattern)];
            let query = FileQuery { file_name: &name, filters: &filters, extension, ..Default::default() };
            if let Some(path) = save_file(owner, &query) {
                let recording = view.borrow().recording();
                let saved = if extension == "csv" { recording.save_csv(&path) } else { recording.save_json(&path) };
                view.borrow_mut().notice = Some(match saved {
                    Ok(()) => tf!("MonSavedFmt", path.display().to_string()),
                    Err(e) => tf!("MonSaveFailedFmt", e.to_string()),
                });
            }
        }
        Action::Compare => {
            let query = FileQuery { filters: &[("JSON", "*.json")], ..Default::default() };
            if let Some(path) = open_file(owner, &query) {
                let found = Recording::load(&path);
                let mut view = view.borrow_mut();
                view.notice = found.is_none().then(|| t("MonDevNotARecord").into());
                if let Some(found) = found {
                    let averages = found.averages();
                    let version = format!("{} {}", found.product, found.version);
                    view.comparison = Some(Comparison { version: version.trim().into(), averages });
                }
            }
        }
    }
    let changed = std::mem::replace(&mut view.borrow_mut().settings, settings) != settings;
    // The size follows the content.
    let (size, scale, r) = (view.borrow().size(), window.scale(), window.bounds());
    let (w, h) = ((size.w * scale).round() as i32, (size.h * scale).round() as i32);
    let (x, y) = keep_on_screen(r.left, r.top, w, h);
    window.set_bounds(RECT { left: x, top: y, right: x + w, bottom: y + h });
    window.refresh();
    if changed {
        inner.save_overlay(settings);
    }
}

impl View for Overlay {
    fn wake(&mut self) {
        let Some(recorder) = &self.recorder else { return };
        let records = recorder.records.lock().unwrap_or_else(|e| e.into_inner());
        let Some(now) = records.back() else { return };
        self.now = Some(*now);
        for (peak, metric) in self.peaks.iter_mut().zip(&METRICS) {
            if let Some(v) = (metric.read)(now) {
                *peak = Some(peak.map_or(v, |p| p.max(v)));
            }
        }
        let reads: [fn(&Record) -> Option<f64>; 3] =
            [|r| r.own.cpu_percent, |r| r.own.private_bytes.map(|b| b as f64), |r| r.frame_ms];
        let skip = records.len().saturating_sub(CURVE);
        for (curve, read) in self.curves.iter_mut().zip(reads) {
            curve.clear();
            curve.extend(records.iter().skip(skip).map(|r| read(r).map_or(f32::NAN, |v| v as f32)));
        }
    }

    fn ui(&mut self, ui: &mut Ui<'_>) {
        let c = ui.colors;
        let all = ui.bounds();
        ui.scene.rounded(all, 8.0, c.popup, Some((1.0, c.popup_border)));
        let mut area = all.inset_xy(12.0, 0.0);
        let mut head = area.cut_top(HEAD);
        ui.drag_area(head);

        let mut action = None;
        let hwnd = ui.hwnd();
        let button = |ui: &mut Ui<'_>, head: &mut Rect, id: &str, icon, name: &str| {
            let place = head.cut_right(28.0).centered(28.0, 28.0);
            ui.icon_button(id, place, icon, name, ButtonKind::Subtle).clicked
        };
        if button(ui, &mut head, "close", icons::CLOSE, t("ShotClose")) {
            action = Some(Action::Close);
        }
        let collapsed = self.settings.collapsed;
        let (icon, name) =
            if collapsed { (icons::CHEVRON_DOWN, t("MonDevExpand")) } else { (icons::CHEVRON_UP, t("MonDevCollapse")) };
        if button(ui, &mut head, "collapse", icon, name) {
            action = Some(Action::Collapse);
        }
        let more = button(ui, &mut head, "more", icons::MORE, t("MonDevMenu"));
        if more || ui.wants_context_menu(all, false) {
            let (items, actions) = self.menu();
            let (inner, at) = (self.inner.clone(), tray::cursor_position());
            defer(move || {
                let chosen = native_menu(hwnd, at, &items).and_then(|id| actions.get(id as usize - 1).copied());
                if let (Some(action), Some(inner)) = (chosen, inner.upgrade()) {
                    run(&inner, action);
                }
            });
        }
        head.cut_right(8.0);
        ui.label(head, t("MonDevTitle"), TITLE, c.text);

        let shown = |m: &Metric, v: Option<f64>| v.map_or_else(|| MISSING.to_owned(), |v| m.unit.text(v));
        if collapsed {
            let now = self.now.unwrap_or_default();
            let part = |i: usize| shown(&METRICS[i], self.now.and_then(|_| (METRICS[i].read)(&now)));
            let line = format!("CPU {}  •  {}  •  {} fps", part(0), part(2), part(13));
            ui.label(area.cut_top(20.0), line, SMALL, c.text_secondary);
        } else {
            let curves = area.cut_top(CURVES);
            let titles = [t("MonDevCpu"), t("MonDevPrivate"), t("MonDevFrame")];
            for (i, mut place) in curves.columns(3, 10.0).enumerate() {
                ui.label(place.cut_top(16.0), titles[i], TextStyle::size(11.0), c.text_muted);
                place.cut_bottom(8.0);
                ui.scene.rounded(place, 4.0, c.track.fade(0.35), None);
                let values = &self.curves[i];
                let top = values.iter().copied().filter(|v| v.is_finite()).fold(0.0, f32::max);
                let options =
                    ChartOptions { max: Some(nice_maximum(top * 1.1)), capacity: CURVE, ..Default::default() };
                let series = [Series { name: titles[i], color: c.series[i], values }];
                ui.line_chart(place.inset(2.0), &series, &options);
            }
            self.table(ui, &mut area, &shown);
        }
        if let Some(notice) = self.notice.as_ref().filter(|_| !collapsed) {
            area.cut_top(4.0);
            ui.label(area.cut_top(20.0), notice, SMALL, c.accent_text);
        }
        if let Some(action) = action {
            let inner = self.inner.clone();
            defer(move || {
                if let Some(inner) = inner.upgrade() {
                    run(&inner, action);
                }
            });
        }
    }

    fn close(&mut self, _: &Window) -> bool {
        let inner = self.inner.clone();
        defer(move || {
            if let Some(inner) = inner.upgrade() {
                inner.set_overlay(false);
            }
        });
        false
    }

    fn message(&mut self, window: &Window, message: u32, _: WPARAM, _: LPARAM) -> Option<LRESULT> {
        if message == WM_EXITSIZEMOVE {
            let r = window.bounds();
            (self.settings.x, self.settings.y) = (Some(r.left), Some(r.top));
            if let Some(inner) = self.inner.upgrade() {
                inner.save_overlay(self.settings);
            }
        }
        None
    }
}

impl Overlay {
    fn table(&self, ui: &mut Ui<'_>, area: &mut Rect, shown: &dyn Fn(&Metric, Option<f64>) -> String) {
        let c = ui.colors;
        let head = TextStyle::size(11.0).end();
        let columns = |line: Rect| {
            let mut line = line;
            let difference = self.comparison.as_ref().map(|_| (line.cut_right(74.0), line.cut_right(96.0)));
            let peak = line.cut_right(88.0);
            let now = line.cut_right(92.0);
            (line, now, peak, difference)
        };
        let (_, now, peak, difference) = columns(area.cut_top(ROW));
        ui.label(now, t("MonDevNow"), head, c.text_muted);
        ui.label(peak, t("MonDevPeak"), head, c.text_muted);
        if let (Some((change, saved)), Some(comparison)) = (difference, &self.comparison) {
            ui.label(saved, &comparison.version, head, c.text_muted);
            ui.label(change, t("MonDevChange"), head, c.text_muted);
        }
        for (i, metric) in METRICS.iter().enumerate() {
            let line = area.cut_top(ROW);
            if i % 2 == 1 {
                ui.scene.rounded(line.inset_xy(-4.0, 0.0), 3.0, c.track.fade(0.25), None);
            }
            let (name, now, peak, difference) = columns(line);
            let value = self.now.as_ref().and_then(metric.read);
            ui.label(name, t(metric.key), SMALL, c.text_secondary);
            ui.label(now, shown(metric, value), SMALL.weight(600).end(), c.text);
            ui.label(peak, shown(metric, self.peaks[i]), SMALL.end(), c.text_muted);
            if let (Some((change, saved)), Some(comparison)) = (difference, &self.comparison) {
                let before = comparison.averages[i];
                ui.label(saved, shown(metric, before), SMALL.end(), c.text_secondary);
                let ratio = value.zip(before).filter(|(_, b)| *b > 0.0).map(|(v, b)| (v / b - 1.0) * 100.0);
                let text = ratio.map_or_else(
                    || MISSING.to_owned(),
                    |r| format!("{}{}", if r > 0.0 { "+" } else { "" }, percent(r, 0)),
                );
                let color = match ratio {
                    Some(r) if r > 5.0 => c.danger_text,
                    Some(r) if r < -5.0 => c.ok_text,
                    _ => c.text_muted,
                };
                ui.label(change, text, SMALL.end(), color);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_survive_the_file_and_compare() {
        let record = |mb: u64, fps| Record {
            own: SelfRecord { private_bytes: Some(mb << 20), threads: Some(4), ..Default::default() },
            fps: Some(fps),
            ..Default::default()
        };
        let recording = Recording {
            product: "MinimalAD".into(),
            version: "1.2".into(),
            saved: Ticks::now(),
            records: vec![record(10, 0.0), record(20, 60.0)],
        };
        let dir = std::env::temp_dir().join(format!("minimalad-overlay-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (json, csv) = (dir.join("a.json"), dir.join("a.csv"));
        recording.save_json(&json).unwrap();
        recording.save_csv(&csv).unwrap();
        let loaded = Recording::load(&json).unwrap();
        assert_eq!(loaded.records, recording.records);
        let averages = loaded.averages();
        assert_eq!(averages[2], Some(f64::from(15 << 20)));
        assert_eq!(averages[0], None);
        let csv = std::fs::read_to_string(csv).unwrap();
        assert!(csv.lines().all(|l| l.split(',').count() == METRICS.len() + 1), "{csv}");
        std::fs::write(&json, "{\"records\": 5}").unwrap();
        assert!(Recording::load(&json).is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
