//! Settings of the engine and the developer section. Changes only count after "Save", as in the C# version.

use std::sync::{Arc, Mutex};

use minimalad_core::config::{DevOptimizationPolicy, EngineBackendMode, MinimalAdConfig};
use minimalad_core::i18n::t;
use minimalad_toolkit::widgets::{BODY, CONTROL_HEIGHT, RowButton, SMALL, TITLE};
use minimalad_toolkit::{ButtonKind, Column, Rect, TableState, Ui, icons, rect};
use windows::Win32::UI::Input::KeyboardAndMouse::VK_DELETE;

use crate::Antivirus;
use crate::page::{GAP, Pick, Picker, Stack, text_height};

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Edit {
    pub mode: EngineBackendMode,
    pub clam_folder: String,
    pub policy: DevOptimizationPolicy,
    pub trusted: Vec<String>,
    pub monitored: Vec<String>,
}

impl Edit {
    fn matches(&self, config: &MinimalAdConfig) -> bool {
        self.mode == config.engine_mode
            && self.clam_folder == config.clam_av_directory
            && self.policy == config.dev_policy
            && self.trusted == config.trusted_dev_directories
            && self.monitored == config.monitored_directories
    }

    fn of(config: &MinimalAdConfig) -> Self {
        Self {
            mode: config.engine_mode,
            clam_folder: config.clam_av_directory.clone(),
            policy: config.dev_policy,
            trusted: config.trusted_dev_directories.clone(),
            monitored: config.monitored_directories.clone(),
        }
    }

    fn write(self, config: &mut MinimalAdConfig) {
        config.engine_mode = self.mode;
        config.clam_av_directory = self.clam_folder;
        config.dev_policy = self.policy;
        config.trusted_dev_directories = self.trusted;
        config.monitored_directories = self.monitored;
    }
}

#[derive(Default)]
pub(crate) struct Settings {
    pub edit: Edit,
    /// What the application has. When it changes, so does `edit`, unless the user is changing something.
    known: Option<Edit>,
    saved: Arc<Mutex<Option<Result<(), String>>>>,
    saving: bool,
    /// The host already has the new values although they could not be saved.
    failed: bool,
    sync_when_saved: bool,
    trusted: TableState,
    monitored: TableState,
}

impl Settings {
    pub fn update(&mut self, antivirus: &Antivirus) {
        let host = &antivirus.host;
        host.read_config(&mut |config| {
            if self.known.as_ref().is_some_and(|known| known.matches(config)) {
                return;
            }
            let new = Edit::of(config);
            if self.known.as_ref().is_none_or(|known| *known == self.edit) {
                self.edit = new.clone();
            }
            self.known = Some(new);
        });
        let saved = self.saved.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(result) = saved {
            self.saving = false;
            self.failed = result.is_err();
            let sync = std::mem::take(&mut self.sync_when_saved);
            match result {
                Ok(()) => {
                    host.set_status(t("ConfigSaved").into());
                    host.telemetry_changed();
                    if sync {
                        host.sync_defender();
                    }
                }
                Err(error) => host.set_status(error),
            }
        }
    }

    pub fn is_changed(&self) -> bool {
        self.failed || self.known.as_ref().is_some_and(|known| *known != self.edit)
    }

    fn save(&mut self, antivirus: &Antivirus) {
        self.edit.clam_folder = self.edit.clam_folder.trim().to_owned();
        let (edit, saved) = (self.edit.clone(), self.saved.clone());
        self.saving = true;
        antivirus.host.change_config(
            Box::new(move |config| edit.write(config)),
            Box::new(move |result| *saved.lock().unwrap_or_else(|e| e.into_inner()) = Some(result)),
        );
    }

    /// The save button and whether there is something to save. Returns the space on its right.
    pub fn save_button(&mut self, ui: &mut Ui<'_>, id: &str, area: Rect, text: &str, antivirus: &Antivirus) {
        let c = ui.colors;
        let mut row = area;
        let place = row.cut_left(ui.button_width(text, Some(icons::SAVE)).min(area.w));
        let ready = self.is_changed() && !self.saving;
        let clicked =
            ui.enabled(ready, |ui| ui.button(id, place, Some(icons::SAVE), text, ButtonKind::Primary)).clicked;
        if clicked {
            self.save(antivirus);
        }
        row.cut_left(12.0);
        if self.saving {
            ui.label(row, t("SecSaving"), SMALL, c.text_muted);
        } else if self.is_changed() {
            ui.label(row, t("SecUnsaved"), SMALL, c.text_secondary);
        }
    }

    /// The developer section.
    pub fn ui(&mut self, ui: &mut Ui<'_>, area: Rect, antivirus: &Antivirus, picker: &Picker) {
        ui.scroll("security-dev", area, |ui, place| {
            let mut stack = Stack::new(place);
            self.policy_card(ui, &mut stack, antivirus);
            let side_by_side = stack.width() >= 860.0;
            let lists = [true, false];
            if side_by_side {
                let w = (stack.width() - GAP) / 2.0;
                let heights = lists.map(|trusted| FolderCard::new(trusted).head_height(ui, w));
                let head = heights[0].max(heights[1]);
                // The lists fill the page, so that long ones show as much as possible.
                let height = (area.h - stack.used(place) - GAP).max(head + 200.0);
                let row = stack.next(height);
                for (index, place) in row.columns(2, GAP).enumerate() {
                    self.folder_card(ui, place, lists[index], head, picker);
                }
                return stack.used(place);
            }
            for trusted in lists {
                let head = FolderCard::new(trusted).head_height(ui, stack.width());
                let place = stack.next(head + 220.0);
                self.folder_card(ui, place, trusted, head, picker);
            }
            stack.used(place)
        });
    }

    fn policy_card(&mut self, ui: &mut Ui<'_>, stack: &mut Stack, antivirus: &Antivirus) {
        const POLICIES: [(DevOptimizationPolicy, &str); 3] = [
            (DevOptimizationPolicy::SkipBuildArtifacts, "SecPolicySkipBuild"),
            (DevOptimizationPolicy::SkipAllRealTimeInTrustedDirs, "SecPolicySkipAll"),
            (DevOptimizationPolicy::Disabled, "SecPolicyOff"),
        ];
        let c = ui.colors;
        let hint_height = text_height(ui, t("SecSyncHint"), SMALL, stack.width() - 32.0);
        let sync = t("BtnSyncDefender");
        let sync_width = ui.button_width(sync, Some(icons::ADMIN));
        let save = t("BtnSaveConfig");
        let save_width =
            ui.button_width(save, Some(icons::SAVE)) + 12.0 + ui.measure(t("SecUnsaved"), &SMALL, 0.0).w + 8.0;
        let inner = stack.width() - 32.0;
        let two_lines = save_width + sync_width + 12.0 > inner;
        let lines = if two_lines { 3.0 } else { 2.0 };
        let height = 32.0 + lines * CONTROL_HEIGHT + (lines - 1.0) * 12.0 + 8.0 + hint_height;
        let mut inside = ui.card(stack.next(height), 16.0);

        let mut row = inside.cut_top(CONTROL_HEIGHT);
        let label = t("OptPolicyLabel");
        ui.label(row.cut_left(ui.measure(label, &BODY, 0.0).w + 4.0), label, BODY, c.text);
        row.cut_left(8.0);
        let names = POLICIES.map(|(_, key)| t(key));
        let selected = POLICIES.iter().position(|(p, _)| *p == self.edit.policy).unwrap_or(0);
        let width = ui.combo_width(&names, false).min(row.w);
        if let Some(i) = ui.combo("dev-policy", row.cut_left(width), label, &names, selected) {
            self.edit.policy = POLICIES[i].0;
        }

        inside.cut_top(12.0);
        let mut row = inside.cut_top(CONTROL_HEIGHT);
        let mut sync_place = if two_lines {
            inside.cut_top(12.0);
            inside.cut_top(CONTROL_HEIGHT)
        } else {
            row.cut_right(sync_width)
        };
        self.save_button(ui, "dev-save", row, save, antivirus);
        let ready = !antivirus.host.is_defender_busy() && !self.saving && self.known.is_some();
        let place = sync_place.cut_left(sync_width.min(sync_place.w));
        let clicked = ui
            .enabled(ready, |ui| ui.button("dev-sync", place, Some(icons::ADMIN), sync, ButtonKind::Secondary))
            .clicked;
        if clicked {
            // Defender gets the folders from the saved configuration.
            if self.is_changed() {
                self.sync_when_saved = true;
                self.save(antivirus);
            } else {
                antivirus.host.sync_defender();
            }
        }
        inside.cut_top(8.0);
        ui.paragraph(inside, t("SecSyncHint"), SMALL, c.text_muted);
    }

    fn folder_card(&mut self, ui: &mut Ui<'_>, area: Rect, trusted: bool, head: f32, picker: &Picker) {
        let c = ui.colors;
        let texts = FolderCard::new(trusted);
        let (state, folders) = if trusted {
            (&mut self.trusted, &mut self.edit.trusted)
        } else {
            (&mut self.monitored, &mut self.edit.monitored)
        };
        let mut remove = None;
        ui.card_filled(area, |ui, inside| {
            let mut body = inside;
            let mut top = body.cut_top(head - 1.0).inset(15.0);
            let used = ui.paragraph(top, t(texts.title), TITLE, c.text);
            top.cut_top(used + 4.0);
            let used = ui.paragraph(top, t(texts.text), SMALL, c.text_secondary);
            top.cut_top(used + 12.0);
            let mut buttons = texts.buttons();
            buttons[1].enabled = !state.selected.is_empty();
            match ui.button_row(top, &buttons).0 {
                Some(0) => picker.open(ui, if trusted { Pick::TrustedFolder } else { Pick::MonitoredFolder }),
                Some(_) => remove = state.selected.first().copied(),
                None => {}
            }
            if folders.is_empty() {
                ui.empty_state(body, icons::FOLDER, t(texts.empty));
                return;
            }
            if ui.focus() == Some(texts.table.into()) && ui.take_key(|k| k.plain(VK_DELETE)) {
                remove = state.selected.first().copied();
            }
            let columns = [Column::share(t("SecColFolder"), 1.0)];
            ui.table(texts.table, body, t(texts.title), &columns, folders.len(), state, |ui, row, _, place| {
                ui.label(place, &folders[row], BODY, c.text);
            });
        });
        if let Some(row) = remove.filter(|row| *row < folders.len()) {
            folders.remove(row);
            state.clear_selection();
        }
    }
}

struct FolderCard {
    title: &'static str,
    text: &'static str,
    empty: &'static str,
    table: &'static str,
    add: (&'static str, &'static str),
    remove: &'static str,
}

impl FolderCard {
    fn new(trusted: bool) -> Self {
        if trusted {
            Self {
                title: "TrustedDevTitle",
                text: "TrustedDevDesc",
                empty: "SecNoTrusted",
                table: "trusted-folders",
                add: ("trusted-add", "BtnAddDevDir"),
                remove: "trusted-remove",
            }
        } else {
            Self {
                title: "MonitoredDirsTitle",
                text: "MonitoredDirsDesc",
                empty: "SecNoMonitored",
                table: "monitored-folders",
                add: ("monitored-add", "BtnAddMonitoredDir"),
                remove: "monitored-remove",
            }
        }
    }

    fn buttons(&self) -> [RowButton<'static>; 2] {
        let mut add = RowButton::new(self.add.0, t(self.add.1));
        add.icon = Some(icons::ADD);
        let mut remove = RowButton::new(self.remove, t("BtnRemoveSelected"));
        remove.icon = Some(icons::REMOVE);
        [add, remove]
    }

    /// Everything above the list.
    fn head_height(&self, ui: &Ui<'_>, width: f32) -> f32 {
        let inner = width - 32.0;
        let mut flow = minimalad_toolkit::Flow::new(rect(0.0, 0.0, inner, 0.0), 8.0);
        for button in self.buttons() {
            flow.place(ui.button_width(button.text, button.icon).min(inner), CONTROL_HEIGHT);
        }
        let texts = text_height(ui, t(self.title), TITLE, inner) + 4.0 + text_height(ui, t(self.text), SMALL, inner);
        32.0 + texts + 12.0 + flow.height()
    }
}
