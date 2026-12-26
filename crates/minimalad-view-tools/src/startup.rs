//! The startup programs page. The list is read when the user asks for it, not when the page is opened.

use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use minimalad_core::i18n::{list_separator, t};
use minimalad_core::text::find_ignore_case;
use minimalad_core::tf;
use minimalad_startup::*;
use minimalad_toolkit::table::ROW_HEIGHT;
use minimalad_toolkit::widgets::{BODY, RowButton, SMALL, TITLE};
use minimalad_toolkit::window::Page;
use minimalad_toolkit::{
    Align, ButtonKind, Column, Flow, Id, MenuItem, Prompt, Rect, TableState, Task, Ui, dialogs, icons, pt, rect,
};

use crate::ToolsHost;
use crate::parts::*;

/// Where the items come from. A test or an example can stand in for this PC.
pub trait StartupSystem: Send + Sync {
    fn read(&self) -> StartupReport;
    fn set_enabled(&self, switch: &StartupSwitch, enabled: bool) -> StartupSwitchResult;
}

struct ThisPc;

impl StartupSystem for ThisPc {
    fn read(&self) -> StartupReport {
        minimalad_startup::read()
    }
    fn set_enabled(&self, switch: &StartupSwitch, enabled: bool) -> StartupSwitchResult {
        minimalad_startup::set_enabled(switch, enabled)
    }
}

/// What can be done with the selected item, in the order of the menu.
#[derive(Clone, Copy, PartialEq)]
enum Command {
    Toggle,
    Open,
    Copy,
    Scan,
}

struct Switching {
    switch: StartupSwitch,
    name: String,
    enable: bool,
    task: Task<StartupSwitchResult>,
}

pub struct StartupPage {
    host: ToolsHost,
    system: Arc<dyn StartupSystem>,
    report: Option<StartupReport>,
    reading: Task<StartupReport>,
    /// Set by a refresh, and by the host after a scan has found malware.
    is_stale: Arc<AtomicBool>,
    switching: Option<Switching>,
    opening: Task<OpenLocation>,
    question: Option<Prompt>,
    hide_windows: bool,
    enabled_only: bool,
    search: String,
    view: StartupView,
    /// Items in the order of the table.
    rows: Vec<usize>,
    table: TableState,
    scroll_to_row: bool,
}

impl StartupPage {
    pub fn new(host: ToolsHost) -> Self {
        Self::with(host, Arc::new(ThisPc))
    }

    pub fn with(host: ToolsHost, system: Arc<dyn StartupSystem>) -> Self {
        Self {
            host,
            system,
            report: None,
            reading: Task::default(),
            is_stale: Arc::default(),
            switching: None,
            opening: Task::default(),
            question: None,
            hide_windows: true,
            enabled_only: true,
            search: String::new(),
            view: StartupView::default(),
            rows: Vec::new(),
            table: TableState::default(),
            scroll_to_row: false,
        }
    }

    fn load(&mut self, ui: &Ui<'_>) {
        if !self.is_working() {
            let system = self.system.clone();
            self.reading.start(ui.waker(), move || system.read());
        }
    }

    fn is_working(&self) -> bool {
        self.reading.is_running() || self.switching.is_some()
    }

    fn selected(&self) -> Option<&StartupItem> {
        self.report.as_ref()?.items.get(*self.rows.get(self.table.current?)?)
    }

    /// Filters and sorts, and keeps the selection on the same item.
    fn show(&mut self, selected: Option<usize>) {
        let Some(report) = &self.report else { return };
        self.view = report.view(self.hide_windows, self.enabled_only);
        let search = self.search.trim();
        let matches = |item: &StartupItem| {
            let publisher = item.publisher.as_deref().unwrap_or_default();
            search.is_empty()
                || [&item.name, publisher, &item.command, &item.location]
                    .iter()
                    .any(|text| find_ignore_case(text, search).is_some())
        };
        self.rows = self.view.rows.iter().copied().filter(|i| matches(&report.items[*i])).collect();
        if let Some((column, descending)) = self.table.sort {
            let key = |i: &usize| cell(&report.items[*i], column).to_lowercase();
            self.rows.sort_by_cached_key(key);
            if descending {
                self.rows.reverse();
            }
        }
        match selected.and_then(|item| self.rows.iter().position(|i| *i == item)) {
            Some(row) => {
                self.table.select(row);
                self.scroll_to_row = true;
            }
            None => self.table.clear_selection(),
        }
    }

    fn selected_index(&self) -> Option<usize> {
        self.table.current.and_then(|r| self.rows.get(r)).copied()
    }

    fn poll(&mut self, ui: &mut Ui<'_>) {
        if self.is_stale.swap(false, Ordering::Relaxed) {
            self.load(ui);
        }
        self.collect();
    }

    /// Takes over finished work, also while another page is in view.
    fn collect(&mut self) {
        if let Some(report) = self.reading.poll() {
            // The same item can have another place in the new list.
            let selected = self.selected().map(|i| (i.name.clone(), i.location.clone()));
            let same = |i: &StartupItem| selected.as_ref().is_some_and(|(n, l)| *n == i.name && *l == i.location);
            let selected = report.items.iter().position(same);
            self.report = Some(report);
            self.show(selected);
        }
        if let Some(result) = self.switching.as_mut().and_then(|s| s.task.poll())
            && let Some(switching) = self.switching.take()
        {
            self.switched(switching, result);
        }
        match self.opening.poll() {
            Some(OpenLocation::Gone) => self.host.say(t("StartupFileGone")),
            Some(OpenLocation::Failed) => self.host.say(t("DiskRevealFailed")),
            _ => {}
        }
    }

    fn switched(&mut self, switching: Switching, result: StartupSwitchResult) {
        let Switching { switch, name, enable, .. } = switching;
        if result == StartupSwitchResult::Done
            && let Some(report) = &mut self.report
        {
            // The new state was read back, so the slow signature checks need not run again.
            report.set_state(&switch, enable);
            let selected = self.selected_index();
            self.show(selected);
        }
        let key = match result {
            StartupSwitchResult::Done if enable => "StartupEnabledFmt",
            // The item has just left the list, so say how to get it back.
            StartupSwitchResult::Done if self.enabled_only => "StartupDisabledHiddenFmt",
            StartupSwitchResult::Done => "StartupDisabledFmt",
            StartupSwitchResult::Cancelled => "StartupSwitchCancelledFmt",
            StartupSwitchResult::NotFound => "StartupSwitchNotFoundFmt",
            StartupSwitchResult::Failed => "StartupSwitchFailedFmt",
        };
        self.host.say(tf!(key, name));
    }

    fn can(&self, command: Command) -> bool {
        let Some(item) = self.selected() else { return false };
        match command {
            Command::Toggle => item.can_switch() && !self.is_working(),
            Command::Open | Command::Scan => item.has_file(),
            Command::Copy => !item.command.is_empty(),
        }
    }

    fn execute(&mut self, ui: &Ui<'_>, command: Command) {
        if !self.can(command) {
            return;
        }
        let Some(item) = self.selected().cloned() else { return };
        match command {
            Command::Toggle => {
                // Unlike the other switches, this one also stops the task's other schedules.
                let is_task = item.switch.as_ref().is_some_and(|s| s.kind == StartupSwitchKind::Task);
                if item.state != StartupState::Disabled && is_task {
                    let text = tf!("StartupTaskConfirmFmt", item.name);
                    let (title, text) = text
                        .split_once("? ")
                        .or_else(|| text.split_once('？'))
                        .map_or((text.as_str(), ""), |(a, b)| (a, b));
                    let title = if text.is_empty() { title.to_owned() } else { format!("{title}?") };
                    self.question =
                        Some(Prompt::confirm(&title, text, t("StartupDisable"), t("RecordCancel")).destructive());
                } else {
                    self.toggle(ui);
                }
            }
            Command::Copy => {
                let copied = dialogs::set_clipboard_text(&item.command);
                self.host.say(t(if copied { "StartupCommandCopied" } else { "DiskCopyFailed" }));
            }
            Command::Open => {
                if let Some(path) = item.file_path {
                    self.opening.start(ui.waker(), move || open_location(&path));
                }
            }
            Command::Scan => {
                let Some(path) = item.file_path else { return };
                if !Path::new(&path).is_file() {
                    self.host.say(t("StartupFileGone"));
                    return;
                }
                let (is_stale, waker) = (self.is_stale.clone(), ui.waker().clone());
                let malware_found = Rc::new(move || {
                    is_stale.store(true, Ordering::Relaxed);
                    waker.wake();
                });
                (self.host.scan_file)(path.into(), malware_found);
            }
        }
    }

    fn toggle(&mut self, ui: &Ui<'_>) {
        let Some(item) = self.selected().filter(|i| i.can_switch() && !self.is_working()) else { return };
        let Some(switch) = item.switch.clone() else { return };
        let enable = item.state == StartupState::Disabled;
        let mut switching =
            Switching { switch: switch.clone(), name: item.name.clone(), enable, task: Task::default() };
        let system = self.system.clone();
        switching.task.start(ui.waker(), move || system.set_enabled(&switch, enable));
        self.switching = Some(switching);
    }

    fn toggle_text(&self) -> &'static str {
        let is_off = self.selected().is_some_and(|i| i.state == StartupState::Disabled);
        t(if is_off { "StartupEnable" } else { "StartupDisable" })
    }

    // --- Drawing ---

    fn filters(&mut self, ui: &mut Ui<'_>, area: &mut Rect) {
        let mut flow = Flow::new(*area, 8.0);
        let selected = self.selected_index();
        let place = flow.place(220.0, 32.0);
        let mut changed = ui.search_box("startup-search", place, t("StartupSearch"), &mut self.search);
        for (id, key, on) in [
            ("startup-enabled", "StartupEnabledOnly", &mut self.enabled_only),
            ("startup-windows", "StartupHideWindows", &mut self.hide_windows),
        ] {
            let place = flow.place(ui.check_box_width(t(key)) + 8.0, 32.0);
            changed |= ui.check_box(id, place, on, t(key));
            if id == "startup-windows" {
                ui.tooltip("startup-windows-hint", place, t("StartupHideWindowsHint"));
            }
        }
        area.cut_top(flow.height() + 8.0);
        if changed {
            self.show(selected);
        }
    }

    fn notices(&self, ui: &mut Ui<'_>, area: &mut Rect) {
        let c = ui.colors;
        let Some(report) = &self.report else { return };
        let summary = tf!(
            "StartupSummaryFmt",
            self.view.rows.len(),
            self.view.enabled,
            self.view.with_notes,
            self.view.hidden_disabled,
            self.view.hidden_windows
        );
        // The normal case without administrator rights, so it is not shown as a warning.
        let hidden = if report.tasks_may_be_hidden { t("StartupTasksHidden") } else { "" };
        let used = ui.paragraph(*area, format!("{summary} {hidden}").trim_end(), SMALL, c.text_secondary);
        area.cut_top(used + 8.0);
        if !report.errors.is_empty() {
            let lines: Vec<String> = report
                .errors
                .iter()
                .map(|e| {
                    if e.access_denied {
                        tf!("StartupDeniedFmt", &e.location)
                    } else {
                        tf!("StartupErrorFmt", &e.location, &e.message)
                    }
                })
                .collect();
            // A long list must not push the table away.
            let more = lines.len().saturating_sub(3);
            let mut text = lines[..lines.len() - more].join("\n");
            if more > 0 {
                text += &format!("\n+{more}");
            }
            let used = ui.notice(*area, icons::WARNING, &text, c.warn, c.warn_text);
            ui.tooltip("startup-errors", rect(area.x, area.y, area.w, used), lines.join("\n"));
            area.cut_top(used + 8.0);
        }
    }

    /// Returns the height it needs.
    fn detail(&mut self, ui: &mut Ui<'_>, area: Rect) -> f32 {
        const TEXT_HEIGHT: f32 = 84.0;
        let c = ui.colors;
        let hint = self.selected().map(|i| t(if i.can_switch() { "StartupToggleHint" } else { "StartupNoSwitchHint" }));
        let buttons = [
            RowButton::new("startup-open", t("StartupOpenLocation")).enabled(self.can(Command::Open)),
            RowButton::new("startup-copy", t("StartupCopyCommand")).enabled(self.can(Command::Copy)),
            RowButton::new("startup-scan", t("StartupScan"))
                .enabled(self.can(Command::Scan))
                .hint(t("StartupScanHint")),
            RowButton::new("startup-toggle", self.toggle_text())
                .enabled(self.can(Command::Toggle))
                .hint(hint.unwrap_or_default()),
        ];
        // The buttons may wrap, so they decide where the card starts.
        let mut flow = Flow::new(area.inset(16.0), 8.0);
        for button in &buttons {
            flow.place(ui.button_width(button.text, button.icon), 32.0);
        }
        let height = 16.0 + TEXT_HEIGHT + 10.0 + flow.height() + 16.0;
        let card = rect(area.x, area.bottom() - height, area.w, height);
        let mut inside = ui.card(card, 16.0);
        let text = inside.cut_top(TEXT_HEIGHT);
        inside.cut_top(10.0);
        match self.selected() {
            None => ui.label(text, t("StartupSelectHint"), BODY.center(), c.text_secondary),
            Some(item) => {
                let mut lines = vec![(t("StartupDetailCommand"), item.command.clone())];
                if let Some(path) = &item.file_path
                    && find_ignore_case(&item.command, path).is_none()
                {
                    lines.push((t("StartupDetailFile"), path.clone()));
                }
                lines.push((t("StartupDetailLocation"), item.location.clone()));
                let notes = notes(item);
                if !notes.is_empty() {
                    lines.push((t("StartupDetailNotes"), notes));
                }
                let mut text = text;
                ui.label(text.cut_top(22.0), &item.name, TITLE, c.text);
                let height = (text.h / lines.len() as f32).min(20.0);
                for (name, value) in lines {
                    ui.label(text.cut_top(height), format!("{name}{value}"), SMALL, c.text_secondary);
                }
            }
        }
        let clicked = ui.button_row(inside, &buttons).0;
        if let Some(index) = clicked {
            self.execute(ui, [Command::Open, Command::Copy, Command::Scan, Command::Toggle][index]);
        }
        height
    }

    fn table(&mut self, ui: &mut Ui<'_>, area: Rect) {
        let c = ui.colors;
        let Some(report) = &self.report else { return };
        if self.rows.is_empty() {
            let is_filtered = !report.items.is_empty();
            let key = if is_filtered { "StartupNoMatches" } else { "StartupEmpty" };
            ui.empty_state(area, if is_filtered { icons::SEARCH } else { icons::POWER }, t(key));
            return;
        }
        let columns = [
            Column::share(t("StartupColName"), 1.3).min(140.0).sortable(),
            Column::fixed(t("StartupColState"), 104.0).min(90.0).sortable(),
            Column::share(t("StartupColPublisher"), 1.1).min(130.0).sortable(),
            Column::share(t("StartupColSource"), 1.0).min(120.0).sortable(),
            Column::share(t("StartupColNotes"), 1.2).min(120.0).sortable(),
            Column::share(t("ColFilePath"), 1.8).min(180.0).sortable(),
        ];
        // The path is also in the details below.
        let shown = if area.w >= 900.0 { 6 } else { 5 };
        if std::mem::take(&mut self.scroll_to_row)
            && let Some(row) = self.table.current
        {
            let top = row as f32 * ROW_HEIGHT;
            ui.scroll_into_view("startup-table", top, top + ROW_HEIGHT, area.h - 34.0);
        }
        let (rows, state) = (&self.rows, &mut self.table);
        let name = t("StartupTitle");
        let out =
            ui.table("startup-table", area, name, &columns[..shown], rows.len(), state, |ui, row, column, area| {
                let item = &report.items[rows[row]];
                let mut area = area;
                match column {
                    0 if item.source.is_task() => {
                        ui.icon(area.cut_left(16.0), icons::HISTORY, 12.0, c.text_muted);
                        ui.tooltip(
                            Id::from(("startup-task", row)),
                            rect(area.x - 16.0, area.y, 16.0, area.h),
                            t("StartupTaskLabel"),
                        );
                        area.cut_left(6.0);
                        ui.label(area, &item.name, BODY.weight(600), c.text);
                    }
                    0 => ui.label(area, &item.name, BODY.weight(600), c.text),
                    1 => {
                        let (fill, color) = match item.state {
                            StartupState::Enabled => (c.ok, c.ok_text),
                            _ => (c.neutral, c.neutral_text),
                        };
                        ui.badge(
                            rect(area.x, area.y + (area.h - 20.0) / 2.0, area.w, 20.0),
                            t(item.state.text_key()),
                            fill,
                            color,
                        );
                    }
                    2 if item.signature == SignatureState::Valid => {
                        let place = area.cut_left(16.0);
                        ui.icon(place, icons::SHIELD, 12.0, c.ok_text);
                        ui.tooltip(Id::from(("startup-signed", row)), place, t("StartupSigned"));
                        area.cut_left(6.0);
                        ui.cell_text(area, cell(item, 2), Align::Start);
                    }
                    4 => ui.label(area, notes(item), BODY, c.warn_text),
                    _ => ui.cell_text(area, cell(item, column), Align::Start),
                }
            });
        if out.sort_changed {
            let selected = self.selected_index();
            self.show(selected);
        }
        if out.context_menu.is_some() {
            let items = vec![
                MenuItem::new(self.toggle_text()).icon(icons::POWER).enabled(self.can(Command::Toggle)),
                MenuItem::new(t("StartupOpenLocation")).icon(icons::FOLDER_OPEN).enabled(self.can(Command::Open)),
                MenuItem::new(t("StartupCopyCommand")).icon(icons::COPY).enabled(self.can(Command::Copy)),
                MenuItem::new(t("StartupScan")).icon(icons::SHIELD).enabled(self.can(Command::Scan)),
            ];
            ui.open_context_menu("startup-menu", pt(area.x + 40.0, area.y + 60.0), items);
        }
        if out.activated.is_some() {
            self.execute(ui, Command::Open);
        }
    }
}

fn notes(item: &StartupItem) -> String {
    item.notes.text_keys().map(t).collect::<Vec<_>>().join(list_separator())
}

fn cell(item: &StartupItem, column: usize) -> String {
    match column {
        0 => item.name.clone(),
        1 => t(item.state.text_key()).into(),
        2 => match &item.publisher {
            None => "-".into(),
            Some(name) if item.signature == SignatureState::Valid => name.clone(),
            Some(name) => tf!("StartupUnverifiedFmt", name),
        },
        3 => t(item.source.text_key()).into(),
        4 => notes(item),
        _ => item.file_path.as_ref().unwrap_or(&item.command).clone(),
    }
}

impl Page for StartupPage {
    fn wake(&mut self) {
        self.collect();
    }

    fn refresh(&mut self) {
        self.is_stale.store(true, Ordering::Relaxed);
    }

    fn ui(&mut self, ui: &mut Ui<'_>, area: Rect) {
        self.poll(ui);
        if let Some(chosen) = ui.menu_result("startup-menu") {
            self.execute(ui, [Command::Toggle, Command::Open, Command::Copy, Command::Scan][chosen.min(3)]);
        }
        let mut area = area;
        let is_reading = self.reading.is_running();
        let text = t(if self.report.is_none() { "ToolsStartScan" } else { "StartupRefresh" });
        let width = ui.button_width(text, Some(icons::REFRESH));
        let place = page_header(ui, &mut area, t("StartupTitle"), t("StartupIntro"), width);
        ui.tooltip("startup-about", rect(area.x, area.y - 58.0, area.w - width - 12.0, 46.0), t("StartupDesc"));
        let clicked = ui.enabled(!self.is_working(), |ui| {
            ui.button("startup-refresh", place, Some(icons::REFRESH), text, ButtonKind::Primary).clicked
        });
        if clicked {
            self.load(ui);
        }
        if self.report.is_none() {
            ui.card_filled(area, |ui, inside| {
                if !is_reading {
                    ui.empty_state(inside, icons::POWER, t("StartupNotScanned"));
                }
            });
            if is_reading {
                busy(ui, area, t("StartupLoading"), "", false, &[]);
            }
            return;
        }
        ui.enabled(!is_reading, |ui| {
            self.filters(ui, &mut area);
            self.notices(ui, &mut area);
            let used = self.detail(ui, area);
            area.cut_bottom(used + 12.0);
            ui.card_filled(area, |ui, inside| self.table(ui, inside));
        });
        if is_reading {
            busy(ui, area, t("StartupLoading"), "", false, &[]);
        }
        if let Some(prompt) = &self.question
            && let Some(answer) = ui.prompt("startup-question", prompt)
        {
            self.question = None;
            if answer == 0 {
                self.toggle(ui);
            }
        }
    }

    fn is_busy(&self) -> bool {
        self.switching.is_some()
    }
}
