//! Which engine scans, and its signatures.

use std::path::PathBuf;
use std::sync::atomic::AtomicBool;

use minimalad_antivirus::models::SignatureUpdateResult;
use minimalad_core::config::EngineBackendMode;
use minimalad_core::i18n::t;
use minimalad_core::tf;
use minimalad_ipc::ClientError;
use minimalad_toolkit::text_box::TextOptions;
use minimalad_toolkit::widgets::{BODY, CONTROL_HEIGHT, RowButton, SMALL, TITLE};
use minimalad_toolkit::{ButtonKind, Flow, Rect, Task, Ui, icons, rect};

use crate::Antivirus;
use crate::page::{Pick, Picker, Stack, text_height};
use crate::settings::Settings;

const FILE_ROW: f32 = 28.0;

#[derive(Default)]
pub(crate) struct Engine {
    work: Task<Result<SignatureUpdateResult, ClientError>>,
}

impl Engine {
    pub fn import(&mut self, ui: &Ui<'_>, antivirus: &Antivirus, file: PathBuf) {
        let client = antivirus.host.client();
        self.work.start(ui.waker(), move || client.import_signature_file(&file));
    }

    fn update(&mut self, ui: &Ui<'_>, antivirus: &Antivirus) {
        antivirus.host.set_status(t("UpdatingSignatures").into());
        let client = antivirus.host.client();
        self.work.start(ui.waker(), move || client.update_signatures(&AtomicBool::new(false)));
    }

    pub fn ui(&mut self, ui: &mut Ui<'_>, area: Rect, antivirus: &Antivirus, settings: &mut Settings, picker: &Picker) {
        if let Some(result) = self.work.poll() {
            antivirus.host.set_status(match result {
                Ok(update) => format!("[{}] {}", update.source_used, update.message),
                Err(error) => error.to_string(),
            });
            antivirus.host.telemetry_changed();
        }
        ui.scroll("security-engine", area, |ui, place| {
            let mut stack = Stack::new(place);
            engine_card(ui, &mut stack, antivirus, settings, picker);
            self.signature_card(ui, &mut stack, antivirus, picker);
            stack.used(place)
        });
    }

    fn signature_card(&mut self, ui: &mut Ui<'_>, stack: &mut Stack, antivirus: &Antivirus, picker: &Picker) {
        let c = ui.colors;
        let mut files = Vec::new();
        let (version, detail) = {
            let mut texts = (t("ServiceChecking").to_owned(), String::new());
            antivirus.host.read_telemetry(&mut |telemetry| {
                let Some(state) = telemetry else { return };
                let database = &state.database_info;
                files.clone_from(&database.loaded_files);
                let clam = t(if state.external_clam_av_available { "ClamDetected" } else { "ClamNotInstalled" });
                texts = (
                    tf!("KpiSigFmt", &database.database_version, database.total_signatures()),
                    tf!("SigDetailFmt", &state.active_engine, clam, database.loaded_file_count),
                );
            });
            texts
        };
        let is_known = !detail.is_empty();
        let inner = stack.width() - 32.0;
        let mut buttons = [
            RowButton::new("signature-update", t("BtnUpdateSigFull")),
            RowButton::new("signature-import", t("BtnImportSig")),
        ];
        let mut flow = Flow::new(rect(0.0, 0.0, inner, 0.0), 8.0);
        for (button, icon) in buttons.iter_mut().zip([icons::REFRESH, icons::UPLOAD]) {
            button.icon = Some(icon);
            button.enabled = !self.work.is_running();
            flow.place(ui.button_width(button.text, button.icon).min(inner), CONTROL_HEIGHT);
        }
        let detail_height = text_height(ui, &detail, BODY, inner);
        let list_height = match files.len() {
            0 if is_known => text_height(ui, t("SecNoSignatures"), BODY, inner) + 8.0,
            count => count as f32 * FILE_ROW,
        };
        let height = 32.0 + 22.0 + 22.0 + detail_height + 12.0 + flow.height() + 12.0 + list_height;
        let mut inside = ui.card(stack.next(height), 16.0);
        ui.label(inside.cut_top(22.0), t("SecSignaturesTitle"), TITLE, c.text);
        let mut line = inside.cut_top(22.0);
        if self.work.is_running() {
            let spinner = line.cut_right(18.0).centered(16.0, 16.0);
            ui.spinner(spinner);
        }
        ui.label(line, version, BODY.weight(600), c.text);
        ui.paragraph(inside, &detail, BODY, c.text_secondary);
        inside.cut_top(detail_height + 12.0);
        let (clicked, used) = ui.button_row(inside, &buttons);
        match clicked {
            Some(0) => self.update(ui, antivirus),
            Some(_) => picker.open(ui, Pick::Signatures),
            None => {}
        }
        inside.cut_top(used + 12.0);
        if files.is_empty() && is_known {
            ui.paragraph(inside, t("SecNoSignatures"), BODY, c.text_muted);
        }
        for (index, file) in files.iter().enumerate() {
            let mut row = inside.cut_top(FILE_ROW);
            if index > 0 {
                ui.separator(row);
            }
            ui.icon(row.cut_left(18.0), icons::FILE, 14.0, c.text_secondary);
            row.cut_left(8.0);
            ui.label(row, file, BODY, c.text);
        }
    }
}

fn engine_card(ui: &mut Ui<'_>, stack: &mut Stack, antivirus: &Antivirus, settings: &mut Settings, picker: &Picker) {
    const MODES: [(EngineBackendMode, &str, &str); 3] = [
        (EngineBackendMode::Auto, "SecModeAuto", "SecModeAutoHint"),
        (EngineBackendMode::BuiltinLightweight, "SecModeBuiltin", "SecModeBuiltinHint"),
        (EngineBackendMode::ClamAvExternal, "SecModeClam", "SecModeClamHint"),
    ];
    let c = ui.colors;
    let inner = stack.width() - 32.0;
    let labels = [t("EngineModeLabel"), t("ClamAvDirLabel")];
    let label_width = labels.iter().map(|l| ui.measure(l, &BODY, 0.0).w).fold(0.0, f32::max) + 16.0;
    let field = inner - label_width;
    let selected = MODES.iter().position(|(m, ..)| *m == settings.edit.mode).unwrap_or(0);
    let hint = t(MODES[selected].2);
    let about = text_height(ui, t("EngineConfigDesc"), BODY, inner);
    let hint_height = text_height(ui, hint, SMALL, field);
    let height =
        32.0 + 22.0 + about + 16.0 + CONTROL_HEIGHT + 4.0 + hint_height + 12.0 + CONTROL_HEIGHT + 16.0 + CONTROL_HEIGHT;
    let mut inside = ui.card(stack.next(height), 16.0);
    ui.label(inside.cut_top(22.0), t("EngineConfigTitle"), TITLE, c.text);
    ui.paragraph(inside, t("EngineConfigDesc"), BODY, c.text_secondary);
    inside.cut_top(about + 16.0);

    let mut row = inside.cut_top(CONTROL_HEIGHT);
    ui.label(row.cut_left(label_width), labels[0], BODY, c.text);
    let names = MODES.map(|(_, name, _)| t(name));
    let place = row.cut_left(ui.combo_width(&names, false).max(200.0).min(field));
    if let Some(i) = ui.combo("engine-mode", place, labels[0], &names, selected) {
        settings.edit.mode = MODES[i].0;
    }
    inside.cut_top(4.0);
    let mut row = inside.cut_top(hint_height);
    row.cut_left(label_width);
    ui.paragraph(row, hint, SMALL, c.text_muted);

    inside.cut_top(12.0);
    let mut row = inside.cut_top(CONTROL_HEIGHT);
    ui.label(row.cut_left(label_width), labels[1], BODY, c.text);
    let browse = row.cut_right(CONTROL_HEIGHT);
    row.cut_right(8.0);
    let options = TextOptions { placeholder: t("SecClamPlaceholder"), ..Default::default() };
    ui.text_box_with("clam-folder", row, labels[1], &mut settings.edit.clam_folder, options);
    if ui.icon_button("clam-browse", browse, icons::FOLDER_OPEN, t("SecClamPick"), ButtonKind::Secondary).clicked {
        picker.open(ui, Pick::ClamFolder);
    }
    inside.cut_top(16.0);
    settings.save_button(ui, "engine-save", inside.cut_top(CONTROL_HEIGHT), t("BtnSaveEngine"), antivirus);
}
