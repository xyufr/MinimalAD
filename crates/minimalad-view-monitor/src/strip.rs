//! The strip of live values on the taskbar: what it shows, how it is drawn, and the small window that holds it.

use std::rc::Rc;

use minimalad_core::config::{PerfMetricKind, PerfThemeMode, PerformanceMonitorConfig, TaskbarDisplayMode, parse_hex};
use minimalad_core::format::speed_compact;
use minimalad_performance::{HistoryPoint, Snapshot};
use minimalad_toolkit::renderer::TextEngine;
use minimalad_toolkit::ui::{Cursor, NodeInfo};
use minimalad_toolkit::*;
use windows::Win32::Foundation::RECT;
use windows::Win32::UI::WindowsAndMessaging::{GetWindowRect, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER, SetWindowPos};

use crate::texts::{MISSING, legible};

/// Samples behind a sparkline.
pub const SPARK: usize = 32;
const PADDING: f32 = 10.0;
const MEGABYTE: f64 = 1024.0 * 1024.0;

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub kind: PerfMetricKind,
    pub value: String,
    /// 0 to 1. `None` without a measurement.
    pub share: Option<f32>,
    pub color: Color,
    /// 0 to 1, oldest first, not a number where nothing was measured. Empty outside the graph mode.
    pub spark: Vec<f32>,
}

/// Everything that decides how the strip looks. Equal contents need no new picture.
#[derive(Clone, Debug, PartialEq)]
pub struct Content {
    pub mode: TaskbarDisplayMode,
    pub font: Rc<str>,
    pub font_size: f32,
    pub spacing: f32,
    /// For a light taskbar.
    pub light: bool,
    /// Looks like a part of the taskbar and has no surface of its own.
    pub seamless: bool,
    pub items: Vec<Item>,
}

impl Content {
    pub fn new(
        config: &PerformanceMonitorConfig,
        snapshot: Option<&Snapshot>,
        recent: &[HistoryPoint],
        light: bool,
        seamless: bool,
    ) -> Self {
        let graph = config.display_mode == TaskbarDisplayMode::Graph;
        let bars = config.display_mode == TaskbarDisplayMode::Standard;
        let items = config
            .ordered_enabled_metrics()
            .map(|kind| {
                let (value, share, color) = read(kind, snapshot, config);
                // Hundredths are about the pixels of a bar.
                let share = share.filter(|_| bars).map(|s| (s * 100.0).round() / 100.0);
                let color = shade(parse_hex(color).unwrap_or(0x10B981), light);
                let spark = if graph { recent.iter().map(|p| spark(kind, p)).collect() } else { Vec::new() };
                Item { kind, value, share, color, spark }
            })
            .collect();
        Self {
            mode: config.display_mode,
            font: config.font_family.as_str().into(),
            font_size: config.font_size as f32,
            spacing: config.item_spacing as f32,
            light,
            seamless,
            items,
        }
    }

    fn face(&self, text: &TextEngine) -> FontFace {
        if &*self.font == "Segoe UI" { FontFace::Ui } else { text.custom_face(&self.font) }
    }

    fn styles(&self, text: &TextEngine) -> (TextStyle, TextStyle) {
        let face = self.face(text);
        (
            TextStyle::size((self.font_size * 0.82).max(8.0)).face(face),
            TextStyle::size((self.font_size * 0.96).max(9.0)).face(face).weight(600),
        )
    }

    /// The same for every value, so that the strip does not jump about.
    fn item_width(&self, kind: PerfMetricKind, text: &TextEngine) -> f32 {
        let speed = matches!(kind, PerfMetricKind::Net | PerfMetricKind::Ssd);
        let usual = match (self.mode, speed) {
            (TaskbarDisplayMode::Compact, false) => 64.0,
            (TaskbarDisplayMode::Compact, true) => 82.0,
            (TaskbarDisplayMode::Standard, false) => 68.0,
            (TaskbarDisplayMode::Standard, true) => 84.0,
            (TaskbarDisplayMode::Graph, _) => 92.0,
        };
        let (label, value) = self.styles(text);
        let widest = match kind {
            PerfMetricKind::Net => "↓999.9M",
            PerfMetricKind::Ssd => "999.9M",
            PerfMetricKind::Av => "99.9%",
            _ => "100%",
        };
        let label = text.measure(kind.code(), &label, 0.0).w;
        let value = text.measure(widest, &value, 0.0).w;
        let needed = match self.mode {
            TaskbarDisplayMode::Graph => label.max(value) / 0.52,
            _ => label + 5.0 + value,
        };
        needed.max(usual * self.font_size / 11.0).ceil()
    }

    /// In units.
    pub fn width(&self, text: &TextEngine) -> f32 {
        if self.items.is_empty() {
            return 68.0;
        }
        let items: f32 = self.items.iter().map(|i| self.item_width(i.kind, text)).sum();
        (items + self.spacing * (self.items.len() - 1) as f32 + PADDING * 2.0).clamp(64.0, 920.0)
    }

    /// For screen readers.
    pub fn spoken(&self) -> String {
        let mut text = String::from("MinimalAD");
        for item in &self.items {
            text.push_str(", ");
            text.push_str(item.kind.code());
            text.push(' ');
            text.push_str(&item.value);
        }
        text
    }
}

/// Text, filling of the bar and configured color of one metric.
fn read<'a>(
    kind: PerfMetricKind,
    snapshot: Option<&Snapshot>,
    config: &'a PerformanceMonitorConfig,
) -> (String, Option<f32>, &'a str) {
    let Some(s) = snapshot else {
        return ("--".into(), None, &config.color_low);
    };
    let missing = || (MISSING.to_owned(), None, config.color_low.as_str());
    let whole = |value: f64| (format!("{value:.0}%"), Some((value / 100.0) as f32), config.general_color(value));
    let speed = |arrow: &str, shown: f64, total: f64, full: f64| {
        let share = total / (full * MEGABYTE);
        (format!("{arrow}{}", speed_compact(shown)), Some(share.min(1.0) as f32), config.general_color(share * 100.0))
    };
    match kind {
        PerfMetricKind::Cpu => whole(s.cpu_percent),
        PerfMetricKind::Ram => whole(s.ram_percent),
        PerfMetricKind::Gpu => s.gpu_percent.map_or_else(missing, whole),
        PerfMetricKind::Ssd => match (s.disk_read_bytes_per_second, s.disk_write_bytes_per_second) {
            (None, None) => missing(),
            (read, write) => {
                let total = read.unwrap_or(0.0) + write.unwrap_or(0.0);
                speed("", total, total, 250.0)
            }
        },
        PerfMetricKind::Net => s
            .net_down_bytes_per_second
            .map_or_else(missing, |down| speed("↓", down, down + s.net_up_bytes_per_second.unwrap_or(0.0), 25.0)),
        PerfMetricKind::Def => match &s.defender {
            None => missing(),
            Some(d) => {
                let v = d.cpu_percent;
                let text = if v >= 10.0 { format!("{v:.0}%") } else { format!("{v:.1}%") };
                (text, Some((v * 2.5 / 100.0).min(1.0) as f32), config.defender_color(v))
            }
        },
        PerfMetricKind::Av => {
            let v = s.minimalad_cpu();
            (format!("{v:.1}%"), Some((v * 10.0 / 100.0).min(1.0) as f32), config.general_color(v))
        }
    }
}

fn spark(kind: PerfMetricKind, p: &HistoryPoint) -> f32 {
    // Not measured is negative.
    let sum = |a: f32, b: f32| if a < 0.0 && b < 0.0 { -1.0 } else { a.max(0.0) + b.max(0.0) };
    let (value, full) = match kind {
        PerfMetricKind::Cpu => (p.cpu, 100.0),
        PerfMetricKind::Ram => (p.ram, 100.0),
        PerfMetricKind::Gpu => (p.gpu, 100.0),
        PerfMetricKind::Ssd => (sum(p.disk_read_mb, p.disk_write_mb), 200.0),
        PerfMetricKind::Net => (sum(p.net_down_kb, p.net_up_kb), 2048.0),
        PerfMetricKind::Def => (p.defender_cpu, 50.0),
        PerfMetricKind::Av => (p.minimalad_cpu, 100.0),
    };
    // Steps smaller than a pixel would only cause new pictures that look the same. -1 marks a gap, because values
    // that are not numbers never compare equal.
    if value < 0.0 { -1.0 } else { ((value / full).min(1.0) * 40.0).round() / 40.0 }
}

/// Bright colors get darker on a light taskbar.
fn shade(rgb: u32, light: bool) -> Color {
    let color = Color::rgb(rgb);
    let [_, r, g, b] = color.channels();
    let brightness = (f32::from(r.max(g).max(b)) + f32::from(r.min(g).min(b))) / 510.0;
    if !light || brightness <= 0.52 {
        return color;
    }
    let dim = |v: u8, by: f32| (f32::from(v) * by) as u32;
    Color::rgb(dim(r, 0.78) << 16 | dim(g, 0.72) << 8 | dim(b, 0.72))
}

pub fn is_light(config: &PerformanceMonitorConfig, taskbar_is_light: bool) -> bool {
    match config.theme_mode {
        PerfThemeMode::Auto => taskbar_is_light,
        PerfThemeMode::Light => true,
        PerfThemeMode::Dark => false,
    }
}

/// Draws the strip into `area`. Also used for the preview in the settings.
pub fn draw(scene: &mut Scene, text: &TextEngine, c: &Content, area: Rect, hovered: bool) {
    let ink = if c.light { Color::rgb(0x0F172A) } else { Color::WHITE };
    let mut label_color = if c.light { Color::rgb(0x334155) } else { Color::rgb(0xCBD5E1) };
    let mut value_color = ink;
    if theme::is_high_contrast() {
        (label_color, value_color) = (theme::palette().text, theme::palette().text);
    }
    if c.seamless {
        if hovered {
            let pill = if c.light { Color(0x1800_0000) } else { Color(0x1CFF_FFFF) };
            scene.rounded(area, 6.0, pill, None);
        }
    } else {
        let (fill, border) =
            if c.light { (Color(0xF5F3_F6FA), Color(0x4B0F_172A)) } else { (Color(0xF01C_1E24), Color(0x41FF_FFFF)) };
        scene.rounded(area, 6.0, fill.fade(if hovered { 1.0 } else { 0.94 }), Some((1.0, border)));
    }
    let (label, value) = c.styles(text);
    let paper = Color::rgb(if c.light { 0xEEF2F8 } else { 0x1C1E24 });
    let track = ink.fade(if c.light { 0.16 } else { 0.20 });
    let mut x = area.x + PADDING;
    scene.push_clip(area, 0.0);
    for item in &c.items {
        let w = c.item_width(item.kind, text);
        let place = rect(x, area.y, w, area.h);
        x += w + c.spacing;
        let code = item.kind.code();
        match c.mode {
            TaskbarDisplayMode::Compact => {
                let (a, b) = (text.measure(code, &label, 0.0).w, text.measure(&item.value, &value, 0.0).w);
                let left = place.x + (w - a - 4.0 - b) / 2.0;
                scene.text(rect(left, place.y, a + 1.0, place.h), code, label, label_color);
                scene.text(
                    rect(left + a + 4.0, place.y, b + 1.0, place.h),
                    item.value.as_str(),
                    value,
                    legible(item.color, paper),
                );
            }
            TaskbarDisplayMode::Standard => {
                let line = value.size * 1.4;
                let mut inside = place.centered(w, line + 5.0);
                let top = inside.cut_top(line);
                scene.text(top, code, label, label_color);
                scene.text(rect(top.x, top.y, top.w + 1.0, top.h), item.value.as_str(), value.end(), value_color);
                let bar = rect(inside.x, inside.bottom() - 3.0, w, 3.0);
                scene.rounded(bar, 1.5, track, None);
                if let Some(share) = item.share.filter(|s| *s > 0.0) {
                    scene.rounded(rect(bar.x, bar.y, (w * share).max(3.0), bar.h), 1.5, item.color, None);
                }
            }
            TaskbarDisplayMode::Graph => {
                let mut graph = place;
                let column = graph.cut_left(w * 0.52);
                let line = value.size * 1.3;
                let mut lines = column.centered(column.w, line * 2.0);
                scene.text(lines.cut_top(line), code, label, label_color);
                let shown = rect(lines.x, lines.y, lines.w + 1.0, lines.h);
                scene.text(shown, item.value.as_str(), value, legible(item.color, paper));
                let frame = graph.centered(graph.w, (area.h - 10.0).clamp(12.0, 30.0));
                scene.rounded(frame, 3.0, ink.fade(0.09), None);
                sparkline(scene, frame.inset(1.5), &item.spark, item.color);
            }
        }
    }
    scene.pop_clip();
}

fn sparkline(scene: &mut Scene, area: Rect, values: &[f32], color: Color) {
    let step = area.w / (SPARK - 1) as f32;
    let start = area.right() - step * values.len().saturating_sub(1) as f32;
    let mut run = Vec::new();
    for (i, v) in values.iter().copied().chain([-1.0]).enumerate() {
        if v >= 0.0 {
            run.push(pt(start + step * i as f32, area.bottom() - area.h * v));
        } else if run.len() > 1 {
            let below = Some((area.bottom(), color.fade(0.23)));
            scene.curve(std::mem::take(&mut run).into(), false, 1.3, color, below);
        } else {
            run.clear();
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum StripEvent {
    /// Left click. The area of the strip on the screen.
    Open(RECT),
    /// Right click, or the menu key.
    Menu(i32, i32),
    /// Dragged to this place on the screen.
    Moved(i32, i32),
}

/// The window of a strip.
pub struct StripView {
    pub content: Content,
    pub movable: bool,
    events: Rc<dyn Fn(StripEvent)>,
    /// Mouse and window when the button went down, and whether it became a drag.
    drag: Option<((i32, i32), (i32, i32), bool)>,
}

impl StripView {
    pub fn new(content: Content, movable: bool, events: Rc<dyn Fn(StripEvent)>) -> Self {
        Self { content, movable, events, drag: None }
    }
}

impl View for StripView {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        let area = ui.bounds();
        let r = ui.interact("strip".into(), area, NodeInfo::new(Role::Button, self.content.spoken()));
        if r.hovered {
            ui.set_cursor(Cursor::Hand);
        }
        // Nearly invisible, but it catches the mouse between the letters.
        ui.scene.fill(area, Color(0x0180_8080));
        let text = ui.text_engine().clone();
        draw(ui.scene, &text, &self.content, area, r.hovered || r.held);

        let hwnd = ui.hwnd();
        let bounds = || {
            let mut r = RECT::default();
            // SAFETY: `r` is a valid output.
            let _ = unsafe { GetWindowRect(hwnd, &mut r) };
            r
        };
        let mouse = tray::cursor_position();
        if r.pressed && self.movable {
            let at = bounds();
            self.drag = Some((mouse, (at.left, at.top), false));
        }
        if let Some((from, origin, moving)) = &mut self.drag
            && r.held
        {
            let (dx, dy) = (mouse.0 - from.0, mouse.1 - from.1);
            *moving |= dx.abs() > 4 || dy.abs() > 4;
            if *moving {
                let flags = SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE;
                // SAFETY: moves the own window.
                let _ = unsafe { SetWindowPos(hwnd, None, origin.0 + dx, origin.1 + dy, 0, 0, flags) };
            }
        }
        if matches!(ui.event(), Event::MouseUp { button: MouseButton::Left })
            && let Some((_, _, true)) = self.drag.take()
        {
            let at = bounds();
            (self.events)(StripEvent::Moved(at.left, at.top));
        } else if r.clicked {
            self.drag = None;
            (self.events)(StripEvent::Open(bounds()));
        }
        if ui.wants_context_menu(area, r.focused) {
            (self.events)(StripEvent::Menu(mouse.0, mouse.1));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use minimalad_performance::ProcessUse;

    fn snapshot() -> Snapshot {
        Snapshot {
            cpu_percent: 72.4,
            ram_percent: 40.0,
            disk_read_bytes_per_second: Some(100.0 * MEGABYTE),
            disk_write_bytes_per_second: Some(25.0 * MEGABYTE),
            defender: Some(ProcessUse { cpu_percent: 20.0, ..Default::default() }),
            ..Default::default()
        }
    }

    #[test]
    fn values_match_the_csharp_strip() {
        let c = PerformanceMonitorConfig::default();
        let s = snapshot();
        assert_eq!(read(PerfMetricKind::Cpu, Some(&s), &c), ("72%".into(), Some(0.724), &*c.color_high));
        assert_eq!(read(PerfMetricKind::Ssd, Some(&s), &c), ("125.0M".into(), Some(0.5), &*c.color_medium));
        assert_eq!(read(PerfMetricKind::Def, Some(&s), &c), ("20%".into(), Some(0.5), &*c.color_high));
        assert_eq!(read(PerfMetricKind::Gpu, Some(&s), &c).0, "N/A");
        assert_eq!(read(PerfMetricKind::Net, Some(&s), &c).0, "N/A");
        assert_eq!(read(PerfMetricKind::Cpu, None, &c).0, "--");
    }

    #[test]
    fn changes_that_cannot_be_seen_make_equal_contents() {
        let config = PerformanceMonitorConfig::default();
        let make = |cpu| {
            let s = Snapshot { cpu_percent: cpu, ..snapshot() };
            Content::new(&config, Some(&s), &[], false, true)
        };
        assert_eq!(make(12.1), make(12.4));
        assert_ne!(make(12.1), make(13.0));
    }

    #[test]
    fn follows_order_and_choice() {
        let config = PerformanceMonitorConfig {
            metric_order: vec![PerfMetricKind::Av, PerfMetricKind::Cpu, PerfMetricKind::Ram],
            enabled_metrics: vec![PerfMetricKind::Cpu, PerfMetricKind::Av],
            ..Default::default()
        };
        let c = Content::new(&config, None, &[], true, false);
        assert_eq!(c.items.iter().map(|i| i.kind).collect::<Vec<_>>(), [PerfMetricKind::Av, PerfMetricKind::Cpu]);
        assert_eq!(c.spoken(), "MinimalAD, AV --, CPU --");
    }

    #[test]
    fn width_does_not_depend_on_values() {
        let text = TextEngine::new().unwrap();
        for mode in [TaskbarDisplayMode::Compact, TaskbarDisplayMode::Standard, TaskbarDisplayMode::Graph] {
            for font_family in ["Segoe UI", "Consolas", "No such font"] {
                let config = PerformanceMonitorConfig {
                    display_mode: mode,
                    font_family: font_family.into(),
                    enabled_metrics: PerfMetricKind::ALL.to_vec(),
                    ..Default::default()
                };
                let empty = Content::new(&config, None, &[], true, true).width(&text);
                assert_eq!(Content::new(&config, Some(&snapshot()), &[], true, true).width(&text), empty);
                assert!((300.0..=920.0).contains(&empty), "{empty}");
            }
        }
    }
}
