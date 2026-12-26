//! The page with every setting of the monitor, a live preview of the strip and the Defender alert log.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::{Rc, Weak};

use minimalad_core::config::*;
use minimalad_core::i18n::t;
use minimalad_core::{paths, tf};
use minimalad_performance::{HistoryRange, SpikeIncident};
use minimalad_toolkit::dialogs::pick_color;
use minimalad_toolkit::text_box::TextOptions;
use minimalad_toolkit::ui::{Cursor, NodeInfo};
use minimalad_toolkit::widgets::{BODY, CONTROL_HEIGHT, RowButton, SMALL, TITLE};
use minimalad_toolkit::*;

use crate::Inner;
use crate::flyout::{export_incidents, pick_csv};
use crate::strip::{self, Content};
use crate::texts::*;

const INTERVALS: [i32; 4] = [500, 1000, 2000, 5000];
const RETENTIONS: [i32; 4] = [1, 6, 12, 24];
const FONTS: [&str; 5] = ["Segoe UI", "Segoe UI Variable Text", "Consolas", "Cascadia Mono", "Arial"];
const PLACES: [TaskbarPlacementMode; 3] =
    [TaskbarPlacementMode::TaskbarEmbedded, TaskbarPlacementMode::FloatingDocked, TaskbarPlacementMode::TrayOnly];
const MODES: [TaskbarDisplayMode; 3] =
    [TaskbarDisplayMode::Compact, TaskbarDisplayMode::Standard, TaskbarDisplayMode::Graph];
const THEMES: [PerfThemeMode; 3] = [PerfThemeMode::Auto, PerfThemeMode::Light, PerfThemeMode::Dark];
const INCIDENTS: usize = 50;
const GAP: f32 = 16.0;
const LINE: f32 = 40.0;
const METRIC: f32 = 44.0;

/// The numbers the user types: smallest, largest, step and decimals.
const FIELDS: [(f64, f64, f64, usize); 5] =
    [(8.0, 16.0, 0.5, 1), (2.0, 28.0, 1.0, 0), (1.0, 100.0, 1.0, 0), (1.0, 600.0, 1.0, 0), (10.0, 3600.0, 10.0, 0)];
const FONT_SIZE: usize = 0;
const SPACING: usize = 1;
const THRESHOLD: usize = 2;
const DURATION: usize = 3;
const COOLDOWN: usize = 4;

struct Drag {
    kind: PerfMetricKind,
    /// From the top of the row to the mouse.
    grip: f32,
}

pub(crate) struct State {
    draft: PerformanceMonitorConfig,
    saved: PerformanceMonitorConfig,
    numbers: [String; FIELDS.len()],
    colors: [String; 4],
    fonts: Vec<String>,
    autostart: bool,
    incidents: Vec<SpikeIncident>,
    revision: Option<u64>,
    loading: Task<Vec<SpikeIncident>>,
    clearing: Task<Result<(), String>>,
    exporting: Task<Result<PathBuf, String>>,
    table: TableState,
    drag: Option<Drag>,
    notice: Option<(bool, String)>,
    ask: Option<Ask>,
    waker: Option<Waker>,
    visible: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Ask {
    Clear,
    Restore,
}

/// The page. The shell puts it into its main window.
pub struct MonitorPage {
    inner: Weak<Inner>,
    state: Rc<RefCell<State>>,
}

fn color_mut(config: &mut PerformanceMonitorConfig, index: usize) -> &mut String {
    match index {
        0 => &mut config.color_low,
        1 => &mut config.color_medium,
        2 => &mut config.color_high,
        _ => &mut config.color_critical,
    }
}

impl State {
    fn new(config: PerformanceMonitorConfig) -> Self {
        let mut state = Self {
            draft: config.clone(),
            saved: config,
            numbers: Default::default(),
            colors: Default::default(),
            fonts: Vec::new(),
            autostart: false,
            incidents: Vec::new(),
            revision: None,
            loading: Task::default(),
            clearing: Task::default(),
            exporting: Task::default(),
            table: TableState::default(),
            drag: None,
            notice: None,
            ask: None,
            waker: None,
            visible: false,
        };
        state.fill();
        state
    }

    /// Shows the draft in the text boxes.
    fn fill(&mut self) {
        let d = &self.draft;
        let values = [
            d.font_size,
            d.item_spacing.into(),
            d.defender_alert_cpu_threshold,
            d.defender_alert_duration_seconds.into(),
            d.defender_alert_cooldown_seconds.into(),
        ];
        for (text, value) in self.numbers.iter_mut().zip(values) {
            // Not localized: the box also has to read it.
            *text = value.to_string();
        }
        for i in 0..4 {
            self.colors[i] = color_mut(&mut self.draft, i).clone();
        }
    }

    fn number(&self, field: usize) -> Option<f64> {
        let (low, high, ..) = FIELDS[field];
        let value = self.numbers[field].trim().replace(',', ".").parse::<f64>().ok()?;
        (low..=high).contains(&value).then_some(value)
    }

    /// Takes over what the text boxes say, as far as it is valid.
    fn read(&mut self) {
        let numbers: [Option<f64>; FIELDS.len()] = std::array::from_fn(|i| self.number(i));
        let d = &mut self.draft;
        if let Some(v) = numbers[FONT_SIZE] {
            d.font_size = v;
        }
        if let Some(v) = numbers[SPACING] {
            d.item_spacing = v as i32;
        }
        if let Some(v) = numbers[THRESHOLD] {
            d.defender_alert_cpu_threshold = v;
        }
        if let Some(v) = numbers[DURATION] {
            d.defender_alert_duration_seconds = v as i32;
        }
        if let Some(v) = numbers[COOLDOWN] {
            d.defender_alert_cooldown_seconds = v as i32;
        }
        for i in 0..4 {
            if let Some(rgb) = parse_hex(&self.colors[i]) {
                *color_mut(&mut self.draft, i) = format!("#{rgb:06X}");
            }
        }
    }

    fn is_valid(&self) -> bool {
        (0..FIELDS.len()).all(|i| self.number(i).is_some()) && self.colors.iter().all(|c| parse_hex(c).is_some())
    }

    fn is_changed(&self) -> bool {
        self.draft != self.saved || !self.is_valid()
    }

    /// Moves a metric to another place in the order.
    fn reorder(&mut self, kind: PerfMetricKind, to: usize) {
        let order = &mut self.draft.metric_order;
        if let Some(from) = order.iter().position(|k| *k == kind) {
            let kind = order.remove(from);
            order.insert(to.min(order.len()), kind);
        }
    }

    /// The configuration changed elsewhere, for example in the menu of the strip. Edits that are not saved stay.
    pub(crate) fn config_changed(&mut self, config: &PerformanceMonitorConfig, autostart: bool) {
        let edited = self.is_changed();
        let mut config = config.clone();
        if self.visible {
            self.autostart = autostart;
            config.auto_start_with_windows = autostart;
        }
        self.saved = config.clone();
        if edited {
            // Not on this page, so they cannot conflict with an edit.
            (self.draft.floating_x, self.draft.floating_y) = (config.floating_x, config.floating_y);
        } else {
            self.draft = config;
            self.fill();
        }
    }

    pub(crate) fn waker(&self) -> Option<&Waker> {
        self.waker.as_ref().filter(|_| self.visible)
    }
}

impl MonitorPage {
    pub(crate) fn new(inner: &Rc<Inner>) -> Self {
        let state = Rc::new(RefCell::new(State::new((*inner.config()).clone())));
        *inner.page.borrow_mut() = Rc::downgrade(&state);
        Self { inner: Rc::downgrade(inner), state }
    }
}

pub(crate) type SharedState = Weak<RefCell<State>>;

impl Page for MonitorPage {
    fn wake(&mut self) {
        let Some(inner) = self.inner.upgrade() else { return };
        self.state.borrow_mut().poll(&inner);
    }

    fn visible(&mut self, visible: bool) {
        let Some(inner) = self.inner.upgrade() else { return };
        inner.monitor.set_overview_open(visible);
        let mut s = self.state.borrow_mut();
        s.visible = visible;
        if visible {
            // The setting is one of the user, while the file belongs to the PC. So the registry says how it is.
            s.autostart = (inner.host.autostart)();
            if s.draft.auto_start_with_windows == s.saved.auto_start_with_windows {
                s.draft.auto_start_with_windows = s.autostart;
            }
            s.saved.auto_start_with_windows = s.autostart;
            s.revision = None;
            s.poll(&inner);
        } else {
            s.incidents = Vec::new();
            s.fonts = Vec::new();
            s.notice = None;
            s.drag = None;
        }
    }

    fn ui(&mut self, ui: &mut Ui<'_>, area: Rect) {
        let Some(inner) = self.inner.upgrade() else { return };
        let mut s = self.state.borrow_mut();
        if s.waker.is_none() {
            s.waker = Some(ui.waker().clone());
            s.poll(&inner);
        }
        s.ui(ui, area, &inner, &self.state);
    }
}

impl State {
    fn poll(&mut self, inner: &Rc<Inner>) {
        if let Some(found) = self.loading.poll() {
            self.incidents = found;
        }
        if let Some(done) = self.clearing.poll() {
            self.revision = None;
            self.table.clear_selection();
            self.notice = done.err().map(|e| (false, tf!("MonSaveFailedFmt", e)));
        }
        if let Some(done) = self.exporting.poll() {
            self.notice = Some(match done {
                Ok(path) => (true, tf!("PerfExportedCsvFmt", path.display().to_string())),
                Err(e) => (false, tf!("MonSaveFailedFmt", e)),
            });
        }
        let revision = inner.monitor.spike_revision();
        if self.visible
            && self.revision != Some(revision)
            && let Some(waker) = &self.waker
        {
            self.revision = Some(revision);
            let monitor = inner.monitor.clone();
            self.loading.start(waker, move || monitor.recent_spikes(INCIDENTS));
        }
    }

    fn save(&mut self, inner: &Rc<Inner>, message: &str) {
        self.read();
        self.draft.normalize();
        if paths::is_redirected() {
            // Also after restoring the defaults, which turn it on.
            self.draft.auto_start_with_windows = self.autostart;
        }
        let mut result = (true, message.to_owned());
        if self.draft.auto_start_with_windows != self.autostart {
            if (inner.host.set_autostart)(self.draft.auto_start_with_windows) {
                self.autostart = self.draft.auto_start_with_windows;
            } else {
                self.draft.auto_start_with_windows = self.autostart;
                result = (false, t("MonAutostartFailed").to_owned());
            }
        }
        self.saved = self.draft.clone();
        self.fill();
        self.notice = Some(result);
        // Outside of this view, because it opens and closes windows.
        let (inner, config) = (Rc::downgrade(inner), self.draft.clone());
        defer(move || {
            if let Some(inner) = inner.upgrade() {
                inner.change(|c| *c = config);
            }
        });
    }

    fn ui(&mut self, ui: &mut Ui<'_>, area: Rect, inner: &Rc<Inner>, shared: &Rc<RefCell<Self>>) {
        let c = ui.colors;
        let mut area = area;

        // Title and actions.
        let buttons = [
            RowButton::new("panel", t("PerfBtnOpenPanel")).icon(icons::PULSE),
            RowButton::new("save", t("MonSave"))
                .primary()
                .icon(icons::SAVE)
                .enabled(self.is_changed() && self.is_valid()),
        ];
        let widths: f32 = buttons.iter().map(|b| ui.button_width(b.text, b.icon) + 8.0).sum();
        let mut head = area.cut_top(48.0);
        let place = head.cut_right(widths);
        match ui.button_row(rect(place.x, place.y + 8.0, place.w, 32.0), &buttons).0 {
            Some(0) => {
                let inner = inner.clone();
                defer(move || inner.show_flyout(None));
            }
            Some(1) => self.save(inner, t("PerfSavedMsg")),
            _ => {}
        }
        ui.label(head.cut_top(28.0), t("TabPerfMonitor"), TextStyle::size(20.0).weight(600), c.text);
        ui.label(head, t("MonPageSubtitle"), SMALL, c.text_secondary);
        area.cut_top(12.0);
        if let Some((good, text)) = &self.notice {
            let (icon, fill, ink) =
                if *good { (icons::COMPLETED, c.ok, c.ok_text) } else { (icons::WARNING, c.warn, c.warn_text) };
            let h = ui.notice(rect(area.x, area.y, area.w, 0.0), icon, text, fill, ink);
            area.cut_top(h + 12.0);
        }

        // Room for the shadows of the cards.
        let view = rect(area.x - 8.0, area.y - 4.0, area.w + 16.0, area.h + 4.0);
        ui.scroll("monitor settings", view, |ui, place| {
            let w = place.w - 16.0;
            let mut y = place.y + 4.0;
            let next = |y: &mut f32, h: f32| {
                let r = rect(place.x + 8.0, *y, w, h);
                *y += h + GAP;
                r
            };
            let r = next(&mut y, 116.0);
            self.preview(ui, r, inner);
            let h = 28.0 + 8.0 + LINE * 8.0 + 32.0;
            let columns = next(&mut y, h.max(28.0 + 8.0 + 22.0 + METRIC * 7.0 + 32.0));
            let mut columns = columns.columns(2, GAP);
            self.general(ui, columns.next().unwrap_or_default());
            self.metrics(ui, columns.next().unwrap_or_default());
            let columns = next(&mut y, 28.0 + 8.0 + LINE * 7.0 + 32.0);
            let mut columns = columns.columns(2, GAP);
            self.style(ui, columns.next().unwrap_or_default(), shared);
            let mut right = columns.next().unwrap_or_default();
            let hint = ui.measure(t("MonOverlayHint"), &SMALL.wrapped(), right.w - 32.0).h;
            let tools = right.cut_bottom(28.0 + 8.0 + hint + 8.0 + 32.0 + 32.0);
            right.cut_bottom(GAP);
            self.alerts(ui, right);
            self.tools(ui, tools, inner, hint);
            let r = next(&mut y, 330.0);
            self.log(ui, r, inner, shared);
            y - GAP + 12.0 - place.y
        });

        if let Some(ask) = self.ask {
            let cancel = t("ShotSettingsCancel");
            let prompt = match ask {
                Ask::Clear => {
                    Prompt::confirm(t("PerfBtnClearSpikes"), t("MonClearConfirm"), t("MonClear"), cancel).destructive()
                }
                Ask::Restore => Prompt::confirm(
                    t("PerfBtnRestoreDefault"),
                    t("MonRestoreConfirm"),
                    t("PerfBtnRestoreDefault"),
                    cancel,
                ),
            };
            if let Some(answer) = ui.prompt("monitor question", &prompt) {
                self.ask = None;
                match (ask, answer) {
                    (Ask::Clear, 0) => {
                        let monitor = inner.monitor.clone();
                        self.clearing.start(ui.waker(), move || monitor.clear_spikes().map_err(|e| e.to_string()));
                    }
                    (Ask::Restore, 0) => {
                        // Settings this version does not know belong to another one.
                        let other = std::mem::take(&mut self.draft.other);
                        self.draft = PerformanceMonitorConfig { other, ..Default::default() };
                        self.fill();
                        self.save(inner, t("PerfRestoredMsg"));
                    }
                    _ => {}
                }
            }
        }
    }

    fn preview(&self, ui: &mut Ui<'_>, area: Rect, inner: &Rc<Inner>) {
        let c = ui.colors;
        let mut inside = ui.card(area, 16.0);
        ui.label(inside.cut_top(24.0), t("MonPreview"), TITLE, c.text);
        inside.cut_top(8.0);
        let mut draft = self.draft.clone();
        draft.normalize();
        let light = strip::is_light(&draft, inner.taskbar_is_light.get());
        let snapshot = inner.snapshot();
        let recent = inner.recent();
        let content = Content::new(&draft, snapshot.as_deref(), &recent, light, true);
        // The colors of the taskbars of Windows 11, which do not depend on the theme of this program.
        let paper = Color::rgb(if light { 0xEEF2F8 } else { 0x1C1E24 });
        ui.scene.rounded(inside, 8.0, paper, Some((1.0, c.card_border)));
        let text = ui.text_engine().clone();
        let w = content.width(&text);
        let place = rect(inside.right() - w - 16.0, inside.y + 1.0, w, inside.h - 2.0);
        ui.scene.push_clip(inside, 8.0);
        strip::draw(ui.scene, &text, &content, place, false);
        ui.scene.pop_clip();
        let state = if !draft.enabled {
            t("MonPreviewOff")
        } else {
            match draft.placement_mode {
                TaskbarPlacementMode::TaskbarEmbedded => t("MonPreviewTaskbar"),
                TaskbarPlacementMode::FloatingDocked => t("MonPreviewFloating"),
                TaskbarPlacementMode::TrayOnly => t("MonPreviewTray"),
            }
        };
        let ink = Color::rgb(if light { 0x475569 } else { 0xCBD5E1 });
        let rest = rect(inside.x + 16.0, inside.y, (place.x - inside.x - 32.0).max(0.0), inside.h);
        if rest.w > 60.0 {
            ui.label(rest, state, SMALL, ink);
        }
    }

    fn general(&mut self, ui: &mut Ui<'_>, area: Rect) {
        let c = ui.colors;
        let mut inside = ui.card(area, 16.0);
        let mut title = inside.cut_top(28.0);
        let place = title.cut_right(28.0);
        if ui.icon_button("restore", place, icons::UNDO, t("PerfBtnRestoreDefault"), ButtonKind::Subtle).clicked {
            self.ask = Some(Ask::Restore);
        }
        ui.label(title, t("MonGeneral"), TITLE, c.text);
        inside.cut_top(8.0);
        let d = &mut self.draft;
        ui.switch("enable", inside.cut_top(LINE), &mut d.enabled, t("PerfSetEnable"));
        let line = inside.cut_top(LINE);
        if paths::is_redirected() {
            let name = t("PerfSetAutoStart");
            ui.enabled(false, |ui| ui.toggle("autostart", line, &mut d.auto_start_with_windows, name));
            let mut text = rect(line.x, line.y + 2.0, line.w - 52.0, LINE - 4.0);
            ui.label(text.cut_top(20.0), name, BODY, c.text_muted);
            ui.label(text, t("ShellSetAutostartPortable"), SMALL, c.text_muted);
            ui.tooltip("autostart", line, t("ShellSetAutostartPortable"));
        } else {
            ui.switch("autostart", line, &mut d.auto_start_with_windows, t("PerfSetAutoStart"));
        }
        ui.switch("secondary", inside.cut_top(LINE), &mut d.show_on_secondary_taskbars, t("PerfSetMultiMon"));

        let places = [t("MonPlaceTaskbar"), t("MonPlaceFloating"), t("MonPlaceTray")];
        let modes = [t("MonModeCompact"), t("MonModeStandard"), t("MonModeGraph")];
        let themes = [t("MonThemeAuto"), t("ThemeLight"), t("ThemeDark")];
        let widest = [&places, &modes, &themes].map(|i| ui.combo_width(i, false)).into_iter().fold(120.0, f32::max);
        let wanted = widest.min(inside.w * 0.6);
        let choose = |ui: &mut Ui<'_>, line: Rect, id: &str, name: &str, items: &[&str], at: Option<usize>| {
            let mut line = line;
            let place = line.cut_right(wanted).centered(wanted, CONTROL_HEIGHT);
            line.cut_right(8.0);
            ui.label(line, label(name), BODY, c.text);
            ui.combo(id, place, label(name), items, at.unwrap_or(0))
        };
        let at = PLACES.iter().position(|p| *p == d.placement_mode);
        if let Some(i) = choose(ui, inside.cut_top(LINE), "place", t("PerfSetPlacementLabel"), &places, at) {
            d.placement_mode = PLACES[i];
        }
        let at = MODES.iter().position(|m| *m == d.display_mode);
        if let Some(i) = choose(ui, inside.cut_top(LINE), "mode", t("PerfSetDisplayModeLabel"), &modes, at) {
            d.display_mode = MODES[i];
        }
        let at = THEMES.iter().position(|m| *m == d.theme_mode);
        if let Some(i) = choose(ui, inside.cut_top(LINE), "theme", t("PerfSetThemeLabel"), &themes, at) {
            d.theme_mode = THEMES[i];
        }
        let texts = INTERVALS.map(|i| if i < 1000 { format!("{i} ms") } else { format!("{} s", i / 1000) });
        let at = INTERVALS.iter().position(|i| *i == d.refresh_interval_ms);
        let items = texts.each_ref().map(String::as_str);
        if let Some(i) = choose(ui, inside.cut_top(LINE), "interval", t("PerfSetIntervalLabel"), &items, at) {
            d.refresh_interval_ms = INTERVALS[i];
        }
        let texts = RETENTIONS.map(|h| tf!("MonHoursFmt", h));
        let at = RETENTIONS.iter().position(|h| *h == d.history_retention_hours);
        let items = texts.each_ref().map(String::as_str);
        if let Some(i) = choose(ui, inside.cut_top(LINE), "retention", t("PerfSetRetentionLabel"), &items, at) {
            d.history_retention_hours = RETENTIONS[i];
        }
    }

    fn metrics(&mut self, ui: &mut Ui<'_>, area: Rect) {
        let c = ui.colors;
        let mut inside = ui.card(area, 16.0);
        ui.label(inside.cut_top(28.0), t("MonMetrics"), TITLE, c.text);
        ui.label(inside.cut_top(22.0), t("PerfSetMetricsHint"), SMALL, c.text_secondary);
        inside.cut_top(8.0);
        let list = rect(inside.x, inside.y, inside.w, METRIC * PerfMetricKind::ALL.len() as f32);

        if let (Some(drag), Some(mouse)) = (&self.drag, ui.track_mouse(ui.bounds())) {
            let at = ((mouse.y - drag.grip - list.y) / METRIC).round().clamp(0.0, 6.0) as usize;
            let kind = drag.kind;
            self.reorder(kind, at);
        }
        let order = self.draft.metric_order.clone();
        let mut moved = None;
        for (i, kind) in order.iter().copied().enumerate() {
            let slot = rect(list.x, list.y + METRIC * i as f32, list.w, METRIC);
            let dragged = self.drag.as_ref().filter(|d| d.kind == kind).map(|d| d.grip);
            let mut row = match (dragged, ui.mouse()) {
                (Some(grip), Some(mouse)) => {
                    rect(slot.x, (mouse.y - grip).clamp(list.y, list.bottom() - METRIC), slot.w, METRIC)
                }
                _ => slot,
            };
            let id = Id::new("metric").with(kind.code());
            if dragged.is_some() {
                ui.scene.rounded(row, 6.0, c.selected.fade(0.8), None);
            }
            // The keyboard has the two buttons.
            let grip = row.cut_left(24.0);
            let r = ui.interact(id.with("grip"), grip, NodeInfo::new(Role::Image, t("MonDragHint")).mouse_only());
            ui.icon(grip, icons::DRAG, 12.0, c.text_muted);
            if r.hovered || dragged.is_some() {
                ui.set_cursor(Cursor::SizeNs);
            }
            if r.pressed
                && let Some(mouse) = ui.mouse()
            {
                self.drag = Some(Drag { kind, grip: mouse.y - slot.y });
            }
            ui.enabled(i + 1 < order.len(), |ui| {
                let place = row.cut_right(28.0).centered(28.0, 28.0);
                if ui
                    .icon_button(id.with("down"), place, icons::CHEVRON_DOWN, t("PerfBtnMoveDown"), ButtonKind::Subtle)
                    .clicked
                {
                    moved = Some((kind, i + 1));
                }
            });
            ui.enabled(i > 0, |ui| {
                let place = row.cut_right(28.0).centered(28.0, 28.0);
                if ui
                    .icon_button(id.with("up"), place, icons::CHEVRON_UP, t("PerfBtnMoveUp"), ButtonKind::Subtle)
                    .clicked
                {
                    moved = Some((kind, i - 1));
                }
            });
            row.cut_right(4.0);
            let mut on = self.draft.is_enabled(kind);
            let name = format!("{} – {}", kind.code(), describe(kind));
            if ui.check_box_named(id, row.cut_left(76.0), &mut on, kind.code(), &name) {
                if on {
                    self.draft.enabled_metrics.push(kind);
                } else {
                    self.draft.enabled_metrics.retain(|k| *k != kind);
                }
            }
            ui.label(row, describe(kind), SMALL, c.text_secondary);
        }
        if let Some((kind, to)) = moved {
            self.reorder(kind, to);
        }
        if !ui.is_left_down() || matches!(ui.event(), Event::MouseUp { .. }) {
            self.drag = None;
        }
    }

    /// A line with a text on the left and a number on the right.
    fn number_line(&mut self, ui: &mut Ui<'_>, line: Rect, field: usize, name: &str, unit: &str) {
        let c = ui.colors;
        let (low, high, step, decimals) = FIELDS[field];
        let mut line = line;
        let id = Id::new("number").with(field);
        let value = self.number(field);
        let mut add = 0.0;
        let place = line.cut_right(28.0).centered(28.0, 28.0);
        ui.enabled(value.is_none_or(|v| v < high), |ui| {
            let name = tf!("MonMoreFmt", label(name));
            if ui.icon_button(id.with("more"), place, icons::ADD, &name, ButtonKind::Subtle).clicked {
                add = step;
            }
        });
        let place = line.cut_right(28.0).centered(28.0, 28.0);
        ui.enabled(value.is_none_or(|v| v > low), |ui| {
            let name = tf!("MonLessFmt", label(name));
            if ui.icon_button(id.with("less"), place, icons::REMOVE, &name, ButtonKind::Subtle).clicked {
                add = -step;
            }
        });
        line.cut_right(4.0);
        let unit_width = ui.measure("px", &SMALL, 0.0).w.max(ui.measure(unit, &SMALL, 0.0).w) + 2.0;
        ui.label(line.cut_right(unit_width), unit, SMALL, c.text_muted);
        line.cut_right(6.0);
        let place = line.cut_right(64.0).centered(64.0, CONTROL_HEIGHT);
        let options = TextOptions {
            allowed: Some(|ch| ch.is_ascii_digit() || ch == '.' || ch == ','),
            invalid: value.is_none(),
            ..Default::default()
        };
        let r = ui.text_box_with(id, place, label(name), &mut self.numbers[field], options);
        if value.is_none() {
            ui.tooltip(id, place, tf!("MonRangeHintFmt", low, high));
        }
        if add != 0.0 {
            let next = (value.unwrap_or(low) + add).clamp(low, high);
            self.numbers[field] = format!("{next:.decimals$}").trim_end_matches(".0").to_owned();
        }
        if r.changed || add != 0.0 {
            self.read();
        }
        line.cut_right(8.0);
        ui.label(line, label(name), BODY, c.text);
    }

    fn style(&mut self, ui: &mut Ui<'_>, area: Rect, shared: &Rc<RefCell<Self>>) {
        let c = ui.colors;
        let mut inside = ui.card(area, 16.0);
        ui.label(inside.cut_top(28.0), t("PerfSetStyleTitle"), TITLE, c.text);
        inside.cut_top(8.0);
        if self.fonts.is_empty() {
            let mut fonts: Vec<String> = FONTS.iter().map(|f| f.to_string()).collect();
            let mut rest = ui.text_engine().families();
            rest.sort_by_key(|f| f.to_lowercase());
            rest.retain(|f| !fonts.contains(f));
            fonts.append(&mut rest);
            if !fonts.contains(&self.draft.font_family) {
                fonts.insert(0, self.draft.font_family.clone());
            }
            self.fonts = fonts;
        }
        let mut line = inside.cut_top(LINE);
        let place = line.cut_right(190.0).centered(190.0, CONTROL_HEIGHT);
        let items: Vec<&str> = self.fonts.iter().map(String::as_str).collect();
        let at = self.fonts.iter().position(|f| *f == self.draft.font_family).unwrap_or(usize::MAX - 1);
        if let Some(i) = ui.combo("font", place, label(t("PerfSetFontLabel")), &items, at) {
            self.draft.font_family = self.fonts[i].clone();
        }
        line.cut_right(8.0);
        ui.label(line, label(t("PerfSetFontLabel")), BODY, c.text);
        self.number_line(ui, inside.cut_top(LINE), FONT_SIZE, t("PerfSetFontSizeLabel"), "px");
        self.number_line(ui, inside.cut_top(LINE), SPACING, t("PerfSetSpacingLabel"), "px");
        let names = ["PerfSetColorLow", "PerfSetColorMed", "PerfSetColorHigh", "PerfSetColorCrit"].map(t);
        for (i, name) in names.into_iter().enumerate() {
            let mut line = inside.cut_top(LINE);
            let id = Id::new("color").with(i);
            let place = line.cut_right(32.0).centered(32.0, CONTROL_HEIGHT);
            let r = ui.interact(id, place, NodeInfo::new(Role::Button, tf!("MonPickColorFmt", label(name))));
            let current = Color::rgb(parse_hex(color_mut(&mut self.draft, i)).unwrap_or(0));
            let border = if r.hovered { c.accent_text } else { c.input_border };
            ui.scene.rounded(place, 6.0, current, Some((1.0, border)));
            ui.tooltip(id, place, tf!("MonPickColorFmt", label(name)));
            ui.focus_ring(&r, 6.0);
            if r.clicked {
                let (owner, shared, waker) = (ui.hwnd(), shared.clone(), ui.waker().clone());
                defer(move || {
                    if let Some(chosen) = pick_color(Some(owner), current) {
                        let mut state = shared.borrow_mut();
                        state.colors[i] = format!("#{:06X}", chosen.0 & 0xFF_FFFF);
                        state.read();
                        waker.wake();
                    }
                });
            }
            line.cut_right(8.0);
            let place = line.cut_right(84.0).centered(84.0, CONTROL_HEIGHT);
            let options = TextOptions {
                allowed: Some(|ch| ch.is_ascii_hexdigit() || ch == '#'),
                invalid: parse_hex(&self.colors[i]).is_none(),
                ..Default::default()
            };
            if ui.text_box_with(id.with("hex"), place, label(name), &mut self.colors[i], options).changed {
                self.read();
            }
            line.cut_right(8.0);
            ui.label(line, label(name), BODY, c.text);
        }
    }

    fn alerts(&mut self, ui: &mut Ui<'_>, area: Rect) {
        let c = ui.colors;
        let mut inside = ui.card(area, 16.0);
        ui.label(inside.cut_top(28.0), t("MonAlerts"), TITLE, c.text);
        let line = inside.cut_top(36.0);
        ui.switch("alert", line, &mut self.draft.defender_alert_enabled, t("PerfSetDefAlertEnable"));
        let on = self.draft.defender_alert_enabled;
        let height = (inside.h / 3.0).min(LINE);
        ui.enabled(on, |ui| {
            self.number_line(ui, inside.cut_top(height), THRESHOLD, t("MonAlertThreshold"), "%");
            self.number_line(ui, inside.cut_top(height), DURATION, t("MonAlertDuration"), "s");
            self.number_line(ui, inside.cut_top(height), COOLDOWN, t("MonAlertCooldown"), "s");
        });
    }

    fn tools(&mut self, ui: &mut Ui<'_>, area: Rect, inner: &Rc<Inner>, hint: f32) {
        let c = ui.colors;
        let mut inside = ui.card(area, 16.0);
        ui.label(inside.cut_top(28.0), t("MonDevTitle"), TITLE, c.text);
        ui.paragraph(inside.cut_top(hint), t("MonOverlayHint"), SMALL, c.text_secondary);
        inside.cut_top(12.0);
        let mut on = inner.telemetry.is_on();
        if ui.switch("overlay", inside.cut_top(32.0), &mut on, t("MonOverlayShow")) {
            let (inner, waker) = (inner.clone(), ui.waker().clone());
            defer(move || {
                inner.set_overlay(on);
                waker.wake();
            });
        }
    }

    fn log(&mut self, ui: &mut Ui<'_>, area: Rect, inner: &Rc<Inner>, shared: &Rc<RefCell<Self>>) {
        let c = ui.colors;
        let mut inside = ui.card(area, 16.0);
        let any = !self.incidents.is_empty();
        let buttons = [
            RowButton::new("history", t("PerfBtnExportCsv")).icon(icons::EXPORT),
            RowButton::new("export", t("MonExportAlerts")).icon(icons::EXPORT).enabled(any),
            RowButton::new("clear", t("PerfBtnClearSpikes")).icon(icons::TRASH).enabled(any),
        ];
        ui.label(inside.cut_top(24.0), t("MonAlertLog"), TITLE, c.text);
        inside.cut_top(8.0);
        let (clicked, h) = ui.button_row(inside, &buttons);
        inside.cut_top(h + 12.0);
        match clicked {
            Some(2) => self.ask = Some(Ask::Clear),
            Some(which) => {
                let history = which == 0;
                let (owner, monitor, shared, waker) =
                    (ui.hwnd(), inner.monitor.clone(), shared.clone(), ui.waker().clone());
                defer(move || {
                    let (title, name) = if history {
                        (t("PerfExportCsvTitle"), "MinimalAD-PerfHistory")
                    } else {
                        (t("MonExportAlertsTitle"), "MinimalAD-DefenderAlerts")
                    };
                    let Some(path) = pick_csv(owner, title, name) else { return };
                    shared.borrow_mut().exporting.start(&waker, move || {
                        if history {
                            let saved = monitor.export_history(&path, HistoryRange::Hours24);
                            saved.map(|()| path).map_err(|e| e.to_string())
                        } else {
                            export_incidents(&monitor.recent_spikes(1000), path)
                        }
                    });
                });
            }
            None => {}
        }
        ui.scene.rounded(inside, 6.0, Color::TRANSPARENT, Some((1.0, c.grid_line)));
        let inside = inside.inset(1.0);
        if !any {
            if self.loading.is_running() {
                ui.loading(inside, t("MonLoading"));
            } else {
                ui.empty_state(inside, icons::SHIELD, t("MonNoAlerts"));
            }
            return;
        }
        let columns = [
            Column::fixed(t("PerfColSpikeStart"), 158.0).min(150.0),
            Column::fixed(t("PerfColSpikeDur"), 80.0).end().min(70.0),
            Column::fixed(t("PerfColSpikePeak"), 92.0).end().min(80.0),
            Column::share(t("PerfColSpikeDev"), 1.0),
            Column::share(t("PerfColSpikeTop"), 1.6),
        ];
        let rows = &self.incidents;
        ui.table(
            "alert log",
            inside,
            t("MonAlertLog"),
            &columns,
            rows.len(),
            &mut self.table,
            |ui, row, column, place| {
                let i = &rows[row];
                let (text, end) = match column {
                    0 => (date_time(i.started_utc), false),
                    1 => (format!("{} s", number(i.duration_seconds, 1)), true),
                    2 => (percent(i.peak_cpu_percent, 1), true),
                    3 if i.correlated_dev_processes.is_empty() => ("-".into(), false),
                    3 => (i.correlated_dev_processes.join(", "), false),
                    _ => (i.top_processes.join(", "), false),
                };
                ui.label(place, text, if end { BODY.end() } else { BODY }, c.text);
            },
        );
    }
}

/// The C# texts end with a colon, which the new layout does not need.
fn label(text: &str) -> &str {
    text.trim_end().trim_end_matches([':', '：']).trim_end()
}

fn describe(kind: PerfMetricKind) -> &'static str {
    t(match kind {
        PerfMetricKind::Cpu => "MonMetricCpu",
        PerfMetricKind::Ram => "MonMetricRam",
        PerfMetricKind::Gpu => "MonMetricGpu",
        PerfMetricKind::Ssd => "MonMetricSsd",
        PerfMetricKind::Net => "MonMetricNet",
        PerfMetricKind::Def => "MonMetricDef",
        PerfMetricKind::Av => "MonMetricAv",
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_values_reach_the_draft_only_when_valid() {
        let mut s = State::new(PerformanceMonitorConfig::default());
        assert!(!s.is_changed());
        s.numbers[FONT_SIZE] = "12,5".into();
        s.colors[0] = "#12".into();
        s.read();
        assert_eq!((s.draft.font_size, &*s.draft.color_low), (12.5, "#10B981"));
        assert!(s.is_changed() && !s.is_valid());
        s.colors[0] = "00ff00".into();
        s.numbers[COOLDOWN] = "5".into();
        s.read();
        assert_eq!((&*s.draft.color_low, s.draft.defender_alert_cooldown_seconds), ("#00FF00", 120));
        assert!(!s.is_valid(), "5 s is too short");
    }

    #[test]
    fn metrics_move_and_edits_survive_changes_from_the_menu() {
        let mut s = State::new(PerformanceMonitorConfig::default());
        s.reorder(PerfMetricKind::Av, 0);
        assert_eq!(s.draft.metric_order[..2], [PerfMetricKind::Av, PerfMetricKind::Cpu]);
        let moved = PerformanceMonitorConfig { floating_x: Some(5), ..Default::default() };
        s.config_changed(&moved, false);
        assert_eq!((s.draft.metric_order[0], s.draft.floating_x), (PerfMetricKind::Av, Some(5)));
        let mut s = State::new(PerformanceMonitorConfig::default());
        s.config_changed(&PerformanceMonitorConfig { font_size: 9.0, ..Default::default() }, false);
        assert_eq!(s.numbers[FONT_SIZE], "9");
    }
}
