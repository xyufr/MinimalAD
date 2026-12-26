//! Appearance, start with Windows, updates, the service, and the developer overlay.

use std::path::PathBuf;
use std::rc::Rc;

use minimalad_core::i18n::{self, Language, t};
use minimalad_core::paths;
use minimalad_core::tf;
use minimalad_toolkit::widgets::{BODY, SMALL, TITLE};
use minimalad_toolkit::window::Page;
use minimalad_toolkit::{ButtonKind, Rect, Theme, Ui, icons, rect, theme};
use minimalad_update::AutoCheck;

use minimalad_view_capture::{hotkey_field, hotkey_field_width};

use crate::app::{App, Change};
use crate::shell::{PageId, page_header};

/// Parts of the page that belong to other modules.
pub struct SettingsActions {
    pub overlay_shown: Rc<dyn Fn() -> bool>,
    pub toggle_overlay: Rc<dyn Fn()>,
    /// The preferences hold a new shortcut for the overlay.
    pub overlay_hotkey_changed: Rc<dyn Fn()>,
    pub check_updates_now: Rc<dyn Fn()>,
}

pub struct SettingsPage {
    app: Rc<App>,
    actions: SettingsActions,
    auto_update: bool,
}

const ROW: f32 = 56.0;

impl SettingsPage {
    pub fn new(app: Rc<App>, actions: SettingsActions) -> Self {
        Self { app, actions, auto_update: true }
    }

    fn appearance(&mut self, ui: &mut Ui<'_>, area: Rect) -> f32 {
        let mut card = Rows::begin(ui, area, t("ShellSetAppearance"), 2);
        let place = card.row(ui, icons::PALETTE, t("ThemeLabel"), t("ShellSetThemeHint"), 280.0);
        let names = Theme::ALL.map(|x| t(&format!("Theme{}", x.name())));
        let selected = Theme::ALL.iter().position(|x| *x == theme::current()).unwrap_or(0);
        if let Some(i) = ui.segmented("set-theme", place, t("ThemeLabel"), &names, selected) {
            self.app.set_theme(Theme::ALL[i]);
        }
        let place = card.row(ui, icons::GLOBE, t("ShellSetLanguage"), t("ShellSetLanguageHint"), 280.0);
        let names = Language::ALL.map(Language::native_name);
        let selected = Language::ALL.iter().position(|x| *x == i18n::current()).unwrap_or(0);
        if let Some(i) = ui.segmented("set-language", place, t("ShellSetLanguage"), &names, selected) {
            self.app.set_language(Language::ALL[i]);
        }
        card.height
    }

    fn start(&mut self, ui: &mut Ui<'_>, area: Rect) -> f32 {
        let updates = self.app.updates.borrow().clone();
        let mut card = Rows::begin(ui, area, t("ShellSetStart"), if updates.is_some() { 3 } else { 2 });
        let redirected = paths::is_redirected();
        let hint = if redirected { t("ShellSetAutostartPortable") } else { t("ShellSetAutostartHint") };
        let place = card.row(ui, icons::POWER, t("PerfSetAutoStart"), hint, 44.0);
        let mut on = self.app.autostart();
        if ui.enabled(!redirected, |ui| ui.toggle("autostart", place, &mut on, t("PerfSetAutoStart"))) {
            self.set_autostart(on);
        }
        let place = card.row(ui, icons::DOWNLOAD, t("UpdateAutoCheck"), t("UpdateAutoCheckHint"), 44.0);
        let mut on = self.auto_update;
        if ui.toggle("auto-update", place, &mut on, t("UpdateAutoCheck")) {
            self.auto_update = on;
            if let Err(error) = AutoCheck::default_location().save(on) {
                self.app.set_status(error.to_string());
            } else if on {
                // Otherwise the next check could be a day away.
                (self.actions.check_updates_now)();
            }
        }
        if let Some(updates) = updates {
            let version = tf!("ShellSetUpdateVersionFmt", minimalad_core::VERSION);
            let width = updates.button_width(ui);
            let place = card.row(ui, icons::REFRESH, t("ShellSetUpdate"), &version, width);
            updates.button(ui, place);
        }
        card.height
    }

    fn set_autostart(&mut self, on: bool) {
        if self.app.set_autostart(on) {
            let mut config = self.app.config.borrow().performance_monitor.clone();
            config.auto_start_with_windows = on;
            self.app.save_monitor_config(config);
            self.app.notify(Change::Monitor);
        }
    }

    fn protection(&mut self, ui: &mut Ui<'_>, area: Rect) -> f32 {
        let mut card = Rows::begin(ui, area, t("ShellSetProtection"), 2);
        let (connected, running) = self
            .app
            .telemetry
            .borrow()
            .as_ref()
            .map_or((false, false), |x| (x.service_connected, x.real_time_protection_running));
        let place = card.row(ui, icons::SHIELD, t("KpiRealTimeTitle"), t("ShellSetRealTimeHint"), 44.0);
        let mut on = running;
        if ui.enabled(connected, |ui| ui.toggle("real-time-set", place, &mut on, t("KpiRealTimeTitle"))) {
            self.app.toggle_real_time();
        }
        let hint = t(if connected { "ServiceConnected" } else { "ServiceStandalone" });
        let text = t("ShellSetOpenAntivirus");
        let place = card.row(ui, icons::SETTINGS, t("ShellSetService"), hint, ui.button_width(text, None));
        if ui.button("open-antivirus", place, None, text, ButtonKind::Secondary).clicked {
            self.app.go_to.set(Some(PageId::Antivirus));
        }
        card.height
    }

    fn advanced(&mut self, ui: &mut Ui<'_>, area: Rect) -> f32 {
        let mut card = Rows::begin(ui, area, t("ShellSetAdvanced"), 3);
        let place = card.row(ui, icons::PULSE, t("ShellSetOverlay"), t("ShellSetOverlayHint"), 44.0);
        let mut on = (self.actions.overlay_shown)();
        if ui.toggle("overlay", place, &mut on, t("ShellSetOverlay")) {
            (self.actions.toggle_overlay)();
        }
        let width = hotkey_field_width(ui);
        let place = card.row(ui, icons::PULSE, t("ShellSetOverlayKey"), t("ShellSetOverlayKeyHint"), width);
        let before = self.app.prefs.overlay_hotkey();
        let mut hotkey = before;
        if hotkey_field(ui, "overlay-key", place, t("ShellSetOverlayKey"), &mut hotkey, true).refused {
            self.app.set_status(t("ShotHotkeyNotAllowed"));
        }
        if hotkey != before {
            self.app.prefs.set_overlay_hotkey(hotkey);
            (self.actions.overlay_hotkey_changed)();
        }
        let folder = paths::data_root();
        let text = t("ShellSetOpenFolder");
        let shown = folder.display().to_string();
        let place = card.row(ui, icons::FOLDER_OPEN, t("ShellSetDataFolder"), &shown, ui.button_width(text, None));
        if ui.button("data-folder", place, None, text, ButtonKind::Secondary).clicked {
            open_folder(&self.app, folder);
        }
        card.height
    }
}

fn open_folder(app: &App, folder: PathBuf) {
    if !minimalad_win32::shell::open(&folder.to_string_lossy()) {
        app.set_status(folder.display().to_string());
    }
}

impl Page for SettingsPage {
    fn ui(&mut self, ui: &mut Ui<'_>, area: Rect) {
        let mut area = area;
        page_header(ui, &mut area, PageId::Settings.title(), t("ShellSetText"), 0.0);
        ui.scroll("settings", area, |ui, place| {
            let place = place.inset_xy(2.0, 0.0);
            let mut y = place.y + 2.0;
            for part in [Self::appearance, Self::start, Self::protection, Self::advanced] {
                y += part(self, ui, rect(place.x, y, place.w, 0.0)) + 16.0;
            }
            y - place.y
        });
    }

    fn visible(&mut self, visible: bool) {
        if visible {
            self.app.is_autostart_on();
            self.auto_update = AutoCheck::default_location().load();
        }
    }
}

/// A card with a title and rows of icon, name, explanation and control.
struct Rows {
    inside: Rect,
    height: f32,
    index: usize,
}

impl Rows {
    fn begin(ui: &mut Ui<'_>, area: Rect, title: &str, rows: usize) -> Self {
        let height = 44.0 + ROW * rows as f32 + 6.0;
        let mut inside = ui.card(rect(area.x, area.y, area.w, height), 1.0).inset_xy(16.0, 0.0);
        let color = ui.colors.text;
        ui.label(inside.cut_top(42.0), title, TITLE, color);
        Self { inside, height, index: 0 }
    }

    /// Returns the place of the control, which is `width` wide.
    fn row(&mut self, ui: &mut Ui<'_>, icon: &'static str, name: &str, hint: &str, width: f32) -> Rect {
        let c = ui.colors;
        let mut row = self.inside.cut_top(ROW);
        if self.index > 0 {
            ui.separator(row);
        }
        self.index += 1;
        ui.icon(row.cut_left(24.0), icon, 17.0, c.text_secondary);
        row.cut_left(14.0);
        let control = row.cut_right(width).centered(width, 32.0);
        row.cut_right(16.0);
        let mut text = row.centered(row.w, 38.0);
        ui.label(text.cut_top(20.0), name, BODY, c.text);
        ui.label(text, hint, SMALL, c.text_muted);
        control
    }
}
