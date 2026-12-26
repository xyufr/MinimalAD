//! The first page: Defender settings, live numbers, quick actions and the latest events.

use std::rc::Rc;

use minimalad_antivirus::defender::DefenderOptimizationState;
use minimalad_antivirus::models::ScanVerdict;
use minimalad_core::config::{PerformanceMonitorConfig, parse_hex};
use minimalad_core::format::{Arg, fill};
use minimalad_core::i18n::{self, Language, t};
use minimalad_core::tf;
use minimalad_performance::{HistoryRange, Snapshot};
use minimalad_toolkit::charts::{ChartOptions, Series};
use minimalad_toolkit::widgets::{BODY, CARD_RADIUS, RowButton, SMALL, TITLE};
use minimalad_toolkit::window::Page;
use minimalad_toolkit::{ButtonKind, Color, Column, Fill, Rect, TableState, TextStyle, Ui, icons, rect};

use crate::app::App;
use crate::shell::PageId;

const GAP: f32 = 16.0;
const EVENT_ROWS: f32 = 6.0;

/// What the overview starts in other parts of the program.
pub struct OverviewActions {
    pub scan_downloads: Rc<dyn Fn()>,
    pub open_performance: Rc<dyn Fn()>,
}

pub struct Overview {
    app: Rc<App>,
    actions: OverviewActions,
    snapshot: Option<Snapshot>,
    cpu: Vec<f32>,
    defender: Vec<f32>,
    events: TableState,
}

impl Overview {
    pub fn new(app: Rc<App>, actions: OverviewActions) -> Self {
        Self { app, actions, snapshot: None, cpu: Vec::new(), defender: Vec::new(), events: TableState::default() }
    }

    fn read_monitor(&mut self) {
        let monitor = &self.app.monitor;
        // Without the monitor the last values would stay on screen as if they were current.
        self.snapshot = monitor.is_running().then(|| monitor.latest()).flatten();
        self.cpu.clear();
        self.defender.clear();
        if self.snapshot.is_some() {
            let measured = |v: f32| if v < 0.0 { f32::NAN } else { v };
            for point in monitor.history(HistoryRange::Seconds60) {
                self.cpu.push(measured(point.cpu));
                self.defender.push(measured(point.defender_cpu));
            }
        }
    }

    fn hero(&mut self, ui: &mut Ui<'_>, area: Rect) -> f32 {
        let c = ui.colors;
        let state = self.app.defender.borrow();
        let (badge, fill, color, text) = defender_summary(state.as_ref(), ui);
        drop(state);
        let live = self
            .snapshot
            .as_ref()
            .and_then(|s| s.defender)
            .map(|d| tf!("OverviewDefenderLiveFmt", d.cpu_percent, d.memory_mb));

        // The height follows the text, which is much longer in French.
        let inner = area.w - 40.0;
        let text_width = inner - 60.0;
        let text_height = ui.measure(&text, &BODY.wrapped(), text_width).h;
        let busy = self.app.defender_busy.get();
        let buttons = [
            RowButton::new("optimize", t("BtnOneClickDefOpt")).kind(ButtonKind::Hero).enabled(!busy),
            RowButton::new("limit", t("BtnCpuOnlyLimit")).kind(ButtonKind::HeroSecondary).enabled(!busy),
            RowButton::new("restore", t("BtnRestoreDef")).kind(ButtonKind::HeroSecondary).enabled(!busy),
            RowButton::new("windows-security", t("BtnDefenderSettings").trim_end_matches([' ', '↗']))
                .kind(ButtonKind::HeroSecondary)
                .icon(icons::OPEN_EXTERNAL)
                .hint(t("DefenderSettingsHint")),
        ];
        let mut lines = minimalad_toolkit::Flow::new(rect(0.0, 0.0, text_width, 0.0), 8.0);
        for b in &buttons {
            lines.place(ui.button_width(b.text, b.icon), 32.0);
        }
        let live_height = if live.is_some() { 20.0 } else { 0.0 };
        let title_style = TextStyle::size(16.0).weight(600);
        let title_width = ui.measure(t("DefCardTitle"), &title_style, 0.0).w + 14.0;
        let badge_width = ui.measure(&badge, &TextStyle::size(11.5).weight(600), 0.0).w + 18.0;
        // The badge gets its own line when both do not fit next to each other.
        let badge_line = if title_width + badge_width > text_width { 28.0 } else { 0.0 };
        let height = 18.0 + 26.0 + badge_line + 6.0 + text_height + live_height + 14.0 + lines.height() + 18.0;

        let card = rect(area.x, area.y, area.w, height).snapped(ui.scale);
        let stops = [(0.0, c.hero[0]), (0.55, c.hero[1]), (1.0, c.hero[2])];
        let border = ui.colors.dark.then_some((1.0, c.card_border));
        ui.scene.shadow(card, CARD_RADIUS, 6.0, c.shadow);
        ui.scene.rounded(card, CARD_RADIUS, Fill::Gradient { from: (0.0, 0.0), to: (1.0, 1.0), stops }, border);
        let mut inside = card.inset_xy(20.0, 18.0);
        let icon = inside.cut_left(60.0);
        let circle = rect(icon.x, icon.y, 42.0, 42.0);
        ui.scene.rounded(circle, 12.0, c.hero_icon.fade(0.16), None);
        ui.icon(circle, icons::SHIELD, 21.0, c.hero_icon);

        let mut head = inside.cut_top(26.0);
        ui.label(head.cut_left(title_width), t("DefCardTitle"), title_style, c.hero_title);
        if badge_line > 0.0 {
            head = inside.cut_top(badge_line);
        }
        ui.badge(rect(head.x, head.y + 2.0, head.w, 22.0), &badge, fill, color);
        inside.cut_top(6.0);
        ui.paragraph(inside.cut_top(text_height), &text, BODY, c.hero_text);
        if let Some(live) = live {
            ui.label(inside.cut_top(live_height), live, BODY.weight(600), c.hero_text);
        }
        inside.cut_top(14.0);
        match ui.button_row(inside, &buttons).0 {
            Some(0) => self.app.optimize_defender(true),
            Some(1) => self.app.optimize_defender(false),
            Some(2) => self.app.restore_defender(),
            Some(3) if !minimalad_win32::shell::open("windowsdefender://threatsettings/") => {
                self.app.warn(t("DefenderSettingsUnavailable"));
            }
            _ => {}
        }
        height
    }

    /// Six cards with live values.
    fn numbers(&self, ui: &mut Ui<'_>, area: Rect) -> f32 {
        const HEIGHT: f32 = 92.0;
        let columns = if area.w >= 900.0 { 3 } else { 2 };
        let c = ui.colors;
        let config = self.app.monitor.config();
        let s = self.snapshot.as_ref();
        let none = "--".to_string();
        let degrees = |v: Option<f64>| v.map(|v| format!("{v:.0} °C"));
        let level = |v: Option<f64>| v.map_or(c.track, |v| general_color(&config, v));

        let rate = |v: Option<f64>| v.map_or_else(|| none.clone(), rate_text);
        let cards = [
            Number {
                id: "cpu",
                title: "CPU",
                share: s.map(|s| s.cpu_percent),
                color: level(s.map(|s| s.cpu_percent)),
                value: s.and_then(|s| s.cpu_mhz).map_or(none.clone(), |m| tf!("ShellGigahertzFmt", m / 1000.0)),
                detail: s.and_then(|s| degrees(s.cpu_temperature)).unwrap_or_else(|| t("OverviewNoTemperature").into()),
                icon: icons::PROCESSOR,
            },
            Number {
                id: "ram",
                title: "RAM",
                share: s.map(|s| s.ram_percent),
                color: level(s.map(|s| s.ram_percent)),
                value: s.map_or(none.clone(), |s| tf!("ShellGigabytesFmt", s.ram_used_gb)),
                detail: s.map_or(none.clone(), |s| tf!("OverviewRamTotalFmt", s.ram_total_gb)),
                icon: icons::MEMORY,
            },
            Number {
                id: "gpu",
                title: "GPU",
                share: s.and_then(|s| s.gpu_percent),
                color: level(s.and_then(|s| s.gpu_percent)),
                value: s.and_then(|s| degrees(s.gpu_temperature)).unwrap_or(none.clone()),
                detail: s
                    .and_then(|s| s.gpu_memory_used_mb.zip(s.gpu_memory_total_mb))
                    .map_or(none.clone(), |(used, total)| tf!("ShellMegabytesOfFmt", used, total)),
                icon: icons::SPEED,
            },
            Number {
                id: "ssd",
                title: "SSD",
                share: None,
                color: c.series[1],
                value: rate(s.and_then(|s| s.disk_read_bytes_per_second)),
                detail: tf!("ShellDiskWriteFmt", rate(s.and_then(|s| s.disk_write_bytes_per_second))),
                icon: icons::DRIVE,
            },
            Number {
                id: "net",
                title: t("ShellNetwork"),
                share: None,
                color: c.series[2],
                value: rate(s.and_then(|s| s.net_down_bytes_per_second)),
                detail: tf!("ShellNetUploadFmt", rate(s.and_then(|s| s.net_up_bytes_per_second))),
                icon: icons::NETWORK,
            },
            Number {
                id: "defender",
                title: "Defender",
                share: s.and_then(|s| s.defender).map(|d| d.cpu_percent),
                color: s
                    .and_then(|s| s.defender)
                    .map_or(c.track, |d| parse_color(config.defender_color(d.cpu_percent))),
                value: s.and_then(|s| s.defender).map_or(none.clone(), |d| tf!("ShellMegabytesFmt", d.memory_mb)),
                detail: match s {
                    Some(s) if s.defender.is_some() => tf!("ShellDefenderPeakFmt", s.defender_peak_24h),
                    Some(_) => t("PerfDefNotRunning").into(),
                    None => none.clone(),
                },
                icon: icons::SHIELD,
            },
        ];
        for (index, card) in cards.iter().enumerate() {
            let row = (index / columns) as f32;
            let line = rect(area.x, area.y + row * (HEIGHT + GAP), area.w, HEIGHT);
            if let Some(place) = line.columns(columns, GAP).nth(index % columns) {
                card.show(ui, place);
            }
        }
        let rows = cards.len().div_ceil(columns) as f32;
        rows * HEIGHT + (rows - 1.0) * GAP
    }

    fn chart(&self, ui: &mut Ui<'_>, area: Rect) {
        let c = ui.colors;
        let mut inside = ui.card(area, GAP);
        let mut head = inside.cut_top(28.0);
        let details = ui.button_width(t("OverviewDetails"), None);
        if ui.button("details", head.cut_right(details), None, t("OverviewDetails"), ButtonKind::Secondary).clicked {
            (self.actions.open_performance)();
        }
        ui.label(head, t("OverviewChartTitle"), TITLE, c.text);
        inside.cut_top(8.0);
        let Some(s) = &self.snapshot else {
            let text = if self.app.monitor.is_running() { t("ShellMeasuring") } else { t("OverviewMonitorOff") };
            ui.empty_state(inside, icons::PULSE, text);
            return;
        };
        let line = inside.cut_bottom(18.0);
        let names =
            [format!("CPU {}", percent(s.cpu_percent, 0)), format!("Defender {}", percent(s.defender_cpu(), 1))];
        ui.legend(line, &[(&names[0], c.series[0]), (&names[1], c.series[1])]);
        inside.cut_bottom(8.0);
        let series = [
            Series { name: "CPU", color: c.series[0], values: &self.cpu },
            Series { name: "Defender", color: c.series[1], values: &self.defender },
        ];
        let interval = f64::from(self.app.monitor.config().refresh_interval_ms.max(100)) / 1000.0;
        let time = |ago: usize| tf!("ShellSecondsAgoFmt", ago as f64 * interval);
        let options = ChartOptions {
            capacity: (60.0 / interval) as usize + 1,
            scale: true,
            time: Some(&time),
            ..ChartOptions::default()
        };
        ui.line_chart(inside, &series, &options);
    }

    fn quick_actions(&self, ui: &mut Ui<'_>, area: Rect) {
        let c = ui.colors;
        let mut inside = ui.card(area, GAP);
        ui.label(inside.cut_top(28.0), t("OverviewQuickActions"), TITLE, c.text);
        inside.cut_top(8.0);
        let running = self.app.telemetry.borrow().as_ref().is_some_and(|x| x.real_time_protection_running);
        let real_time = tf!("OverviewRealTimeFmt", t(if running { "KpiRunning" } else { "KpiPaused" }));
        let actions = [
            ("quick-scan", icons::SEARCH, t("BtnQuickDownloads"), ButtonKind::Primary),
            ("signatures", icons::REFRESH, t("BtnUpdateSig"), ButtonKind::Secondary),
            ("real-time", icons::SHIELD, real_time.as_str(), ButtonKind::Secondary),
            ("disk", icons::DISK, t("OverviewAnalyzeDisk"), ButtonKind::Secondary),
            ("cache", icons::HISTORY, t("BtnClearCache"), ButtonKind::Secondary),
        ];
        let height = ((inside.h - 8.0 * 4.0) / 5.0).clamp(30.0, 38.0);
        for (id, icon, text, kind) in actions {
            let clicked = ui.button(id, inside.cut_top(height), Some(icon), text, kind).clicked;
            inside.cut_top(8.0);
            if !clicked {
                continue;
            }
            match id {
                "quick-scan" => (self.actions.scan_downloads)(),
                "signatures" => self.app.update_signatures(),
                "real-time" => self.app.toggle_real_time(),
                "disk" => self.app.go_to.set(Some(PageId::DiskUsage)),
                _ => self.app.clear_scan_cache(),
            }
        }
    }

    /// Three facts about the protection service in one card.
    fn service(&self, ui: &mut Ui<'_>, area: Rect) {
        let telemetry = self.app.telemetry.borrow();
        let none = || "--".to_string();
        let x = telemetry.as_ref();
        let lookups = x.map_or(0, |x| x.scan_cache_hits + x.scan_cache_misses);
        let hit = if lookups > 0 { x.map_or(0, |x| x.scan_cache_hits) as f64 * 100.0 / lookups as f64 } else { 0.0 };
        let facts = [
            (
                t("KpiResourceTitle"),
                x.map_or_else(none, |x| {
                    format!(
                        "CPU {}  ·  {}",
                        percent(x.service_cpu_percent, 2),
                        tf!("ShellMegabytesFmt", x.service_working_set_mb)
                    )
                }),
                x.map_or_else(none, |x| {
                    tf!("KpiPrivateMemFmt", x.service_private_memory_mb, x.active_watched_directories.len())
                }),
            ),
            (
                t("KpiCacheTitle"),
                x.map_or_else(none, |x| tf!("KpiCacheFmt", x.scan_cache_count, hit)),
                x.map_or_else(none, |x| tf!("KpiDevSkipFmt", x.total_dev_optimization_skipped)),
            ),
            (
                t("KpiEngineTitle"),
                x.map_or_else(none, |x| {
                    let info = &x.database_info;
                    tf!("KpiSigFmt", info.database_version.as_str(), info.total_signatures())
                }),
                x.map_or_else(none, |x| x.active_engine.clone()),
            ),
        ];
        let c = ui.colors;
        let inside = ui.card(area, GAP);
        for (index, (mut place, (title, value, detail))) in inside.columns(3, 24.0).zip(facts).enumerate() {
            if index > 0 {
                ui.scene.fill(rect(place.x - 12.0, place.y, 1.0, place.h), c.grid_line);
            }
            ui.label(place.cut_top(18.0), title, SMALL, c.text_secondary);
            ui.label(place.cut_top(24.0), value, TextStyle::size(14.5).weight(600), c.text);
            ui.label(place.cut_top(18.0), detail, SMALL, c.text_muted);
        }
    }

    fn events(&mut self, ui: &mut Ui<'_>, area: Rect) {
        let telemetry = self.app.telemetry.borrow();
        let events = telemetry.as_ref().map_or(&[][..], |x| &x.recent_events);
        let c = ui.colors;
        let state = &mut self.events;
        ui.card_filled(area, |ui, mut inside| {
            let head = inside.cut_top(44.0).inset_xy(GAP, 0.0);
            ui.label(head, t("RecentEventsHeader"), TITLE, c.text);
            if events.is_empty() {
                ui.empty_state(inside, icons::HISTORY, t("NoRecentEvents"));
                return;
            }
            let columns = [
                Column::fixed(t("ColVerdict"), 130.0),
                Column::fixed(t("ColThreat"), 170.0),
                Column::fixed(t("ColEngine"), 150.0).min(80.0),
                Column::fixed(t("ColCacheHit"), 90.0),
                Column::share(t("ColFilePath"), 1.0).min(160.0),
            ];
            ui.table(
                "events",
                inside,
                t("RecentEventsHeader"),
                &columns,
                events.len(),
                state,
                |ui, row, column, place| {
                    let event = &events[row];
                    match column {
                        0 => {
                            let (text, fill, color) = verdict_look(ui, event.verdict);
                            ui.badge(rect(place.x, place.y + 6.0, place.w, 22.0), text, fill, color);
                        }
                        1 => ui.label(place, event.threat_name.as_deref().unwrap_or(""), BODY, c.text),
                        2 => ui.label(place, &event.engine_name, BODY, c.text_secondary),
                        3 => ui.label(
                            place,
                            t(if event.from_cache { "ShellYes" } else { "ShellNo" }),
                            BODY,
                            c.text_secondary,
                        ),
                        _ => ui.label(place, &event.file_path, BODY, c.text),
                    }
                },
            );
        });
    }
}

impl Page for Overview {
    fn ui(&mut self, ui: &mut Ui<'_>, area: Rect) {
        ui.scroll("overview", area, |ui, place| {
            let mut y = place.y;
            // Shadows need a little room at the edges of the scrolled area.
            let place = place.inset_xy(2.0, 0.0);
            let at = |y: f32, h: f32| rect(place.x, y, place.w, h);
            y += 2.0;
            y += self.hero(ui, at(y, 0.0)) + GAP;
            y += self.numbers(ui, at(y, 0.0)) + GAP;

            let mut row = at(y, 270.0);
            y += row.h + GAP;
            let actions = row.cut_right((place.w * 0.32).clamp(240.0, 340.0));
            row.cut_right(GAP);
            self.chart(ui, row);
            self.quick_actions(ui, actions);

            self.service(ui, at(y, 94.0));
            y += 94.0 + GAP;
            let rows = self.app.telemetry.borrow().as_ref().map_or(0, |x| x.recent_events.len()) as f32;
            let height = 44.0 + 34.0 + 34.0 * rows.clamp(3.0, EVENT_ROWS) + 2.0;
            self.events(ui, at(y, height));
            y + height + 6.0 - place.y
        });
    }

    fn wake(&mut self) {
        self.read_monitor();
    }

    fn visible(&mut self, visible: bool) {
        self.app.set_live(visible);
        if visible {
            self.read_monitor();
        } else {
            self.snapshot = None;
            self.cpu = Vec::new();
            self.defender = Vec::new();
        }
    }
}

struct Number {
    id: &'static str,
    title: &'static str,
    /// With a share the card shows a ring, otherwise an icon.
    share: Option<f64>,
    color: Color,
    value: String,
    detail: String,
    icon: &'static str,
}

impl Number {
    fn show(&self, ui: &mut Ui<'_>, area: Rect) {
        let c = ui.colors;
        let mut inside = ui.card(area, 14.0);
        let circle = inside.cut_left(64.0).centered(64.0, 64.0);
        let has_ring = matches!(self.id, "cpu" | "ram" | "gpu" | "defender");
        if has_ring {
            let text = match self.share {
                Some(v) if v > 0.0 && v < 9.95 => percent(v, 1),
                Some(v) => percent(v, 0),
                None => "--".into(),
            };
            ui.ring(self.id, circle, self.share.map(|v| v as f32 / 100.0), 6.0, self.color, &text);
        } else {
            let circle = circle.inset(6.0);
            ui.scene.rounded(circle, 14.0, self.color.fade(0.14), None);
            ui.icon(circle, self.icon, 22.0, self.color);
        }
        inside.cut_left(14.0);
        let mut place = inside.centered(inside.w, 62.0);
        ui.label(place.cut_top(18.0), self.title, SMALL.weight(600), c.text_secondary);
        ui.label(place.cut_top(25.0), &self.value, TextStyle::size(17.0).weight(600), c.text);
        ui.label(place, &self.detail, SMALL, c.text_muted);
    }
}

/// Bytes per second in the largest fitting unit.
fn rate_text(bytes: f64) -> String {
    const KB: f64 = 1024.0;
    if bytes >= KB * KB {
        tf!("ShellMegabyteRateFmt", bytes / (KB * KB))
    } else {
        tf!("ShellKilobyteRateFmt", bytes / KB)
    }
}

fn parse_color(hex: &str) -> Color {
    parse_hex(hex).map_or(Color::rgb(0x10B981), Color::rgb)
}

fn general_color(config: &PerformanceMonitorConfig, percent: f64) -> Color {
    parse_color(config.general_color(percent))
}

pub fn verdict_look(ui: &Ui<'_>, verdict: ScanVerdict) -> (&'static str, Color, Color) {
    let c = &ui.colors;
    match verdict {
        ScanVerdict::Clean => (t("ShellVerdictClean"), c.ok, c.ok_text),
        ScanVerdict::MalwareDetected => (t("ShellVerdictThreat"), c.danger, Color::WHITE),
        ScanVerdict::Skipped => (t("ShellVerdictSkipped"), c.neutral, c.neutral_text),
        ScanVerdict::Error => (t("ShellVerdictError"), c.warn, c.warn_text),
    }
}

/// Badge text, its colors, and the sentence below the title.
fn defender_summary(state: Option<&DefenderOptimizationState>, ui: &Ui<'_>) -> (String, Color, Color, String) {
    let c = &ui.colors;
    let Some(state) = state else {
        return (t("ServiceChecking").into(), c.info, c.info_text, t("DefStatusLoading").into());
    };
    if !state.query_succeeded {
        let error = state.error_message.as_deref().unwrap_or("");
        return (t("DefBadgeAdminNeeded").into(), c.warn, c.warn_text, tf!("DefStatusReadError", error));
    }
    let scope = t(if state.throttle_for_scheduled_scan_only { "DefScopeScheduledOnly" } else { "DefScopeAllScans" });
    let priority = t(if state.enable_low_cpu_priority { "StateOn" } else { "StateOff" });
    let limit = state.scan_avg_cpu_load_factor;
    let text = if state.exclusions_require_admin {
        tf!("DefStatusSummaryAdminExcl", limit, scope, priority)
    } else {
        tf!(
            "DefStatusSummary",
            limit,
            scope,
            priority,
            state.matched_dev_process_count,
            state.total_recommended_dev_processes,
            state.excluded_paths.len(),
        )
    };
    let limited = state.is_cpu_limit_optimized();
    let (badge, fill, color) = if limited && state.are_dev_processes_optimized() {
        (t("DefBadgeFullOptimized").to_string(), c.ok, c.ok_text)
    } else if limited && state.exclusions_require_admin {
        (t("DefBadgeCpuAdminExcl").to_string(), c.info, c.info_text)
    } else if limited {
        (t("DefBadgeCpuOnly").to_string(), c.info, c.info_text)
    } else {
        (tf!("DefBadgeCurrentPct", limit), c.warn, c.warn_text)
    };
    (badge, fill, color, text)
}

/// `12.3%`, in French `12,3 %`.
fn percent(value: f64, decimals: usize) -> String {
    let template = ["{0:0}", "{0:0.0}", "{0:0.00}"][decimals.min(2)];
    let number = fill(template, &[Arg::Float(value)], i18n::current().number_style());
    if i18n::current() == Language::French { format!("{number}\u{202f}%") } else { format!("{number}%") }
}
