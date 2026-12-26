//! Files that were taken away: restore them or delete them for good.

use minimalad_antivirus::quarantine::QuarantineItem;
use minimalad_core::i18n::t;
use minimalad_core::tf;
use minimalad_core::time::Ticks;
use minimalad_ipc::ClientError;
use minimalad_toolkit::widgets::{BODY, RowButton};
use minimalad_toolkit::{Column, Prompt, Rect, TableState, Task, Ui, icons};
use windows::Win32::UI::Input::KeyboardAndMouse::VK_DELETE;

use crate::Antivirus;
use crate::page::GAP;
use crate::scan::{open_path_menu, path_cell, path_menu};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Action {
    Restore,
    Delete,
}

#[derive(Default)]
pub(crate) struct Quarantine {
    items: Option<Vec<QuarantineItem>>,
    loading: Task<Vec<QuarantineItem>>,
    /// Number of finished scans when the list was read.
    read_at: u32,
    table: TableState,
    question: Option<(Action, QuarantineItem)>,
    working: Task<Result<bool, ClientError>>,
    job: Option<(Action, String)>,
    menu: String,
}

impl Quarantine {
    pub fn is_working(&self) -> bool {
        self.working.is_running()
    }

    pub fn release(&mut self) {
        self.items = None;
        self.loading.abandon();
        self.question = None;
    }

    fn load(&mut self, ui: &Ui<'_>, antivirus: &Antivirus) {
        self.read_at = antivirus.finished.get();
        let client = antivirus.host.client();
        self.loading.start(ui.waker(), move || client.list_quarantine());
    }

    fn poll(&mut self, ui: &Ui<'_>, antivirus: &Antivirus) {
        if let Some(mut items) = self.loading.poll() {
            items.sort_by_key(|item| std::cmp::Reverse(item.quarantined_utc.0));
            self.items = Some(items);
        }
        if let Some(result) = self.working.poll()
            && let Some((action, path)) = self.job.take()
        {
            let text = match (action, result) {
                (Action::Restore, Ok(true)) => tf!("QuarantineRestoredFmt", path),
                (Action::Restore, Ok(false)) => t("QuarantineRestoreFailed").into(),
                (Action::Delete, Ok(true)) => t("QuarantineDeleted").into(),
                (Action::Delete, Ok(false)) => t("QuarantineDeleteFailed").into(),
                (Action::Restore, Err(e)) => format!("{} {e}", t("QuarantineRestoreFailed")),
                (Action::Delete, Err(e)) => format!("{} {e}", t("QuarantineDeleteFailed")),
            };
            antivirus.host.set_status(text);
            antivirus.host.telemetry_changed();
            self.table.clear_selection();
            self.load(ui, antivirus);
        }
        let is_old = self.items.is_none() || self.read_at != antivirus.finished.get();
        if is_old && !self.loading.is_running() {
            self.load(ui, antivirus);
        }
    }

    pub fn ui(&mut self, ui: &mut Ui<'_>, area: Rect, antivirus: &Antivirus) {
        self.poll(ui, antivirus);
        let c = ui.colors;
        let mut area = area.inset_xy(2.0, 2.0);
        let selected = self
            .table
            .selected
            .first()
            .and_then(|row| self.items.as_ref()?.get(*row))
            .filter(|_| !self.is_working())
            .cloned();
        let mut buttons = [
            RowButton::new("quarantine-restore", t("BtnRestoreQuarantine")).primary(),
            RowButton::new("quarantine-delete", t("BtnDeleteQuarantine")),
            RowButton::new("quarantine-refresh", t("BtnRefreshQuarantine")),
        ];
        for (button, icon) in buttons.iter_mut().zip([icons::UNDO, icons::TRASH, icons::REFRESH]) {
            button.icon = Some(icon);
            button.enabled = selected.is_some();
        }
        buttons[2].enabled = !self.loading.is_running();
        let (clicked, height) = ui.button_row(area, &buttons);
        area.cut_top(height + GAP);
        match (clicked, &selected) {
            (Some(0), Some(item)) => self.question = Some((Action::Restore, item.clone())),
            (Some(1), Some(item)) => self.question = Some((Action::Delete, item.clone())),
            (Some(2), _) => self.load(ui, antivirus),
            _ => {}
        }

        let table_focused = ui.focus() == Some("quarantine".into());
        if let Some(item) = selected.filter(|_| table_focused)
            && ui.take_key(|k| k.plain(VK_DELETE))
        {
            self.question = Some((Action::Delete, item));
        }
        match &self.items {
            None => {
                let inside = ui.card(area, 16.0);
                ui.loading(inside, t("SecQuarantineLoading"));
            }
            Some(items) if items.is_empty() => {
                let inside = ui.card(area, 16.0);
                ui.empty_state(inside, icons::LOCK, t("SecQuarantineEmpty"));
            }
            Some(items) => {
                let columns = [
                    Column::share(t("ColThreat"), 1.0).min(130.0),
                    Column::share(t("ColOrigPath"), 2.4).min(180.0),
                    Column::fixed(t("ColOrigSize"), 110.0).min(80.0).end(),
                    Column::fixed(t("ColQuarantinedUtc"), 170.0).min(140.0),
                ];
                let state = &mut self.table;
                let mut response = Default::default();
                ui.card_filled(area, |ui, inside| {
                    response = ui.table(
                        "quarantine",
                        inside,
                        t("TabQuarantine"),
                        &columns,
                        items.len(),
                        state,
                        |ui, row, column, place| {
                            let item = &items[row];
                            match column {
                                0 => ui.label(place, &item.threat_name, BODY, c.text),
                                1 => path_cell(ui, place, &item.original_path),
                                2 => ui.cell_text(place, size_text(item.original_size), minimalad_toolkit::Align::End),
                                _ => ui.label(place, utc_text(item.quarantined_utc), BODY, c.text_secondary),
                            }
                        },
                    );
                });
                if let Some(item) = response.context_menu.and_then(|row| items.get(row)) {
                    self.menu.clone_from(&item.original_path);
                    open_path_menu(ui, "quarantine-menu", area);
                }
                path_menu(ui, "quarantine-menu", &self.menu);
            }
        }
        self.ask(ui, antivirus);
    }

    fn ask(&mut self, ui: &mut Ui<'_>, antivirus: &Antivirus) {
        let Some((action, item)) = &self.question else { return };
        let prompt = match action {
            Action::Restore => {
                let text = tf!("SecRestoreAskFmt", &item.original_path, &item.threat_name);
                let mut prompt = Prompt::confirm(t("SecRestoreTitle"), text, t("SecRestore"), t("SecCancel"));
                prompt.kind = minimalad_toolkit::PromptKind::Warning;
                prompt
            }
            Action::Delete => {
                let text = tf!("SecDeleteAskFmt", &item.original_path);
                Prompt::confirm(t("SecDeleteTitle"), text, t("SecDelete"), t("SecCancel")).destructive()
            }
        };
        let Some(answer) = ui.prompt("quarantine-question", &prompt) else { return };
        let Some((action, item)) = self.question.take().filter(|_| answer == 0) else { return };
        let client = antivirus.host.client();
        self.job = Some((action, item.original_path));
        self.working.start(ui.waker(), move || match action {
            Action::Restore => client.restore_quarantine(&item.id),
            Action::Delete => client.delete_quarantine(&item.id),
        });
    }
}

fn size_text(bytes: i64) -> String {
    let style = minimalad_core::i18n::current().number_style();
    minimalad_core::format::fill("{0:N0}", &[bytes.into()], style)
}

fn utc_text(time: Ticks) -> String {
    let at = time.calendar();
    format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02}", at.year, at.month, at.day, at.hour, at.minute, at.second)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_are_sortable_texts() {
        assert_eq!(utc_text(Ticks::parse_iso("2026-12-06T09:03:04.5+00:00").unwrap()), "2026-12-06 09:03:04");
    }
}
