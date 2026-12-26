//! Scanning a file, a folder or the Downloads folder, and the results.

use std::path::Path;
use std::time::Duration;

use minimalad_antivirus::models::ScanVerdict;
use minimalad_core::i18n::t;
use minimalad_core::tf;
use minimalad_toolkit::widgets::{BODY, CONTROL_HEIGHT, RowButton, SMALL};
use minimalad_toolkit::{ButtonKind, Color, Column, MenuItem, Rect, TableState, Ui, dialogs, icons, pt, rect};

use crate::Antivirus;
use crate::antivirus::{Outcome, Running, verdict_text};
use crate::page::{GAP, Pick, Picker};

#[derive(Default)]
pub(crate) struct ScanSection {
    table: TableState,
    /// Path of the row whose context menu is open.
    menu: String,
    shown: u32,
}

impl ScanSection {
    pub fn ui(&mut self, ui: &mut Ui<'_>, area: Rect, antivirus: &Antivirus, picker: &Picker) {
        let mut area = area.inset_xy(2.0, 2.0);
        if self.shown != antivirus.finished.get() {
            self.shown = antivirus.finished.get();
            self.table.clear_selection();
        }
        let idle = !antivirus.is_scanning();
        let mut buttons = [
            RowButton::new("scan-file", t("BtnScanFile")).primary(),
            RowButton::new("scan-folder", t("BtnScanFolder")),
            RowButton::new("scan-downloads", t("BtnQuickDownloads")),
        ];
        for (button, icon) in buttons.iter_mut().zip([icons::FILE, icons::FOLDER, icons::DOWNLOAD]) {
            button.icon = Some(icon);
            button.enabled = idle;
        }
        let (clicked, height) = ui.button_row(area, &buttons);
        match clicked {
            Some(0) => picker.open(ui, Pick::ScanFile),
            Some(1) => picker.open(ui, Pick::ScanFolder),
            Some(_) => antivirus.scan_downloads(),
            None => {}
        }
        area.cut_top(height + GAP);

        if let Some(running) = &*antivirus.running.borrow() {
            running_card(ui, area, running, antivirus);
            return;
        }
        let outcome = antivirus.outcome.borrow();
        let Some(outcome) = &*outcome else {
            let inside = ui.card(area, 16.0);
            ui.empty_state(inside, icons::SEARCH, t("ManualScanPrompt"));
            return;
        };
        let c = ui.colors;
        let (icon, fill, color) = match outcome {
            Outcome::Failed(_) => (icons::WARNING, c.warn, c.warn_text),
            _ if outcome.threats() > 0 => (icons::WARNING, c.danger, Color::WHITE),
            Outcome::Folder { cancelled: true, .. } => (icons::INFO, c.info, c.info_text),
            Outcome::File(r) if r.verdict != ScanVerdict::Clean => (icons::INFO, c.warn, c.warn_text),
            _ => (icons::COMPLETED, c.ok, c.ok_text),
        };
        let height = ui.notice(area, icon, &outcome.text(), fill, color);
        area.cut_top(height + 12.0);
        if matches!(outcome, Outcome::Failed(_)) {
            return;
        }
        if outcome.rows().is_empty() {
            let inside = ui.card(area, 16.0);
            ui.empty_state(inside, icons::FILE, t("SecNoResults"));
            return;
        }
        self.results(ui, area, outcome);
    }

    fn results(&mut self, ui: &mut Ui<'_>, area: Rect, outcome: &Outcome) {
        let c = ui.colors;
        let rows = outcome.rows();
        let verdicts = [ScanVerdict::Clean, ScanVerdict::MalwareDetected, ScanVerdict::Skipped, ScanVerdict::Error];
        let widest =
            verdicts.iter().map(|v| ui.measure(verdict_text(*v), &SMALL.weight(600), 0.0).w).fold(0.0, f32::max);
        let columns = [
            Column::fixed(t("ColVerdict"), widest + 42.0).min(widest + 42.0),
            Column::share(t("ColFilePath"), 3.0).min(170.0),
            Column::share(t("ColThreat"), 1.2).min(110.0),
            Column::share(t("ColDetail"), 1.3).min(110.0),
            Column::fixed(t("ColEngine"), 130.0).min(80.0),
            Column::fixed(t("ColCacheHit"), 90.0).min(70.0),
        ];
        let state = &mut self.table;
        let mut response = Default::default();
        ui.card_filled(area, |ui, inside| {
            response = ui.table(
                "scan-results",
                inside,
                t("TabManualScan"),
                &columns,
                rows.len(),
                state,
                |ui, row, column, place| {
                    let r = &rows[row];
                    match column {
                        0 => verdict_badge(ui, place, r.verdict),
                        1 => path_cell(ui, place, &r.file_path),
                        2 => ui.label(place, r.threat_name.as_deref().unwrap_or(""), BODY, c.text),
                        3 => ui.label(place, r.detail.as_deref().unwrap_or(""), BODY, c.text_secondary),
                        4 => ui.label(place, &r.engine_name, BODY, c.text_secondary),
                        _ => ui.label(place, yes_no(r.from_cache), BODY, c.text_secondary),
                    }
                },
            );
        });
        if let Some(row) = response.context_menu.and_then(|row| rows.get(row)) {
            self.menu.clone_from(&row.file_path);
            open_path_menu(ui, "scan-menu", area);
        }
        path_menu(ui, "scan-menu", &self.menu);
    }
}

pub(crate) fn yes_no(value: bool) -> &'static str {
    t(if value { "ShellYes" } else { "ShellNo" })
}

fn verdict_badge(ui: &mut Ui<'_>, place: Rect, verdict: ScanVerdict) {
    let c = ui.colors;
    let (fill, color) = match verdict {
        ScanVerdict::Clean => (c.ok, c.ok_text),
        ScanVerdict::MalwareDetected => (c.danger, Color::WHITE),
        ScanVerdict::Skipped => (c.neutral, c.neutral_text),
        ScanVerdict::Error => (c.warn, c.warn_text),
    };
    ui.badge(rect(place.x, place.y + 6.0, place.w, 22.0), verdict_text(verdict), fill, color);
}

/// The name first, because the end of a long path is what tells files apart.
pub(crate) fn path_cell(ui: &mut Ui<'_>, place: Rect, path: &str) {
    let c = ui.colors;
    let Some((folder, name)) = path.rsplit_once('\\').filter(|(_, name)| !name.is_empty()) else {
        ui.label(place, path, BODY, c.text);
        return;
    };
    let wanted = ui.measure(name, &BODY, 0.0).w + 2.0;
    let mut rest = place;
    let left = rest.cut_left(wanted.min(place.w));
    ui.label(left, name, BODY, c.text);
    rest.cut_left(10.0);
    if rest.w >= 40.0 {
        ui.label(rest, folder, SMALL, c.text_muted);
    }
    ui.tooltip((path, place.y as usize), place, path);
}

pub(crate) fn open_path_menu(ui: &mut Ui<'_>, id: &str, area: Rect) {
    let items = vec![
        MenuItem::new(t("SecShowInFolder")).icon(icons::FOLDER_OPEN),
        MenuItem::new(t("SecCopyPath")).icon(icons::COPY),
    ];
    ui.open_context_menu(id, pt(area.x + 40.0, area.y + 60.0), items);
}

pub(crate) fn path_menu(ui: &mut Ui<'_>, id: &str, path: &str) {
    match ui.menu_result(id) {
        Some(0) => {
            // Explorer opens the folder when the file is gone, for example into the quarantine.
            let path = Path::new(path);
            let target = if path.exists() { path } else { path.parent().unwrap_or(path) }.to_owned();
            minimalad_toolkit::defer(move || {
                minimalad_win32::shell::show_in_explorer(&target);
            });
        }
        Some(_) => {
            dialogs::set_clipboard_text(path);
        }
        None => {}
    }
}

fn running_card(ui: &mut Ui<'_>, area: Rect, running: &Running, antivirus: &Antivirus) {
    // The time and the numbers. The bar moves by itself.
    ui.repaint_after(Duration::from_millis(250));
    let c = ui.colors;
    let mut inside = ui.card(rect(area.x, area.y, area.w, 132.0), 16.0);
    let text = t("SecCancel");
    let mut head = inside.cut_top(CONTROL_HEIGHT);
    let cancel = head.cut_right(ui.button_width(text, Some(icons::CANCEL)));
    head.cut_right(12.0);
    let key = if running.is_file { "ScanningFileFmt" } else { "ScanningFolderFmt" };
    ui.label(head, tf!(key, running.path.to_string_lossy().as_ref()), BODY.weight(600), c.text);
    let clicked = ui
        .enabled(!running.is_cancelled(), |ui| {
            ui.button("scan-cancel", cancel, Some(icons::CANCEL), text, ButtonKind::Secondary)
        })
        .clicked;
    if clicked {
        antivirus.cancel();
    }
    inside.cut_top(12.0);
    ui.progress("scan-progress", inside.cut_top(6.0), None);
    inside.cut_top(12.0);
    let seconds = running.elapsed().as_secs();
    let time = format!("{}:{:02}", seconds / 60, seconds % 60);
    let progress = running.progress().clone();
    // The service does not tell how far it is, so there is no number to show.
    let line = if progress.files > 0 {
        tf!("SecScanProgressFmt", progress.files, progress.threats, time)
    } else {
        tf!("SecScanElapsedFmt", time)
    };
    ui.label(inside.cut_top(18.0), line, BODY, c.text_secondary);
    ui.label(inside.cut_top(20.0), &progress.current, SMALL, c.text_muted);
}
