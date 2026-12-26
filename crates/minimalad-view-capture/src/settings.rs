//! The settings of screenshots and recordings: shortcuts, save folders and the selection of the active window. The
//! same rows appear in a dialog, where they apply with a button, and on the page, where they apply at once.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use minimalad_capture::settings::{desktop, is_writable};
use minimalad_capture::{FolderKind, Hotkey, HotkeyKind, Settings};
use minimalad_core::i18n::t;
use minimalad_core::text::eq_ignore_case;
use minimalad_core::tf;
use minimalad_toolkit::dialogs::{FileQuery, pick_folder};
use minimalad_toolkit::widgets::{BODY, CONTROL_HEIGHT, RowButton, SMALL, TITLE};
use minimalad_toolkit::{ButtonKind, Rect, Size, Task, Ui, View, Waker, Window, WindowOptions, defer, icons, rect};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Input::KeyboardAndMouse::{VK_ESCAPE, VK_RETURN};

use crate::frame::title_bar;
use crate::hotkeys::{Hotkeys, hotkey_field, hotkey_field_width};
use crate::services::Services;

pub const KINDS: [HotkeyKind; 2] = [HotkeyKind::Screenshot, HotkeyKind::Recording];
const FOLDERS: [FolderKind; 2] = [FolderKind::Screenshots, FolderKind::Recordings];
const ROW: f32 = 54.0;
/// Below this width, the controls of a row go below its name.
const WIDE: f32 = 620.0;

#[derive(Clone, PartialEq)]
enum Problem {
    NotAllowed,
    Same,
    InUse(HotkeyKind, Hotkey),
    NotWritable(PathBuf),
}

impl Problem {
    fn text(&self) -> String {
        match self {
            Problem::NotAllowed => t("ShotHotkeyNotAllowed").into(),
            Problem::Same => t("HotkeysSame").into(),
            Problem::InUse(kind, hotkey) => in_use(*kind, *hotkey),
            Problem::NotWritable(folder) => tf!("SaveFolderNotWritableFmt", folder.to_string_lossy().into_owned()),
        }
    }
}

pub fn in_use(kind: HotkeyKind, hotkey: Hotkey) -> String {
    match kind {
        HotkeyKind::Screenshot => tf!("ShotHotkeyInUseFmt", hotkey.display_text()),
        HotkeyKind::Recording => tf!("RecordHotkeyInUseFmt", hotkey.display_text()),
    }
}

/// Read away from the UI: a folder on the network can take long.
struct Loaded {
    folders: [PathBuf; 2],
    missing: [bool; 2],
    desktop: PathBuf,
    selects_window: bool,
}

type Answers = Arc<Mutex<Vec<(usize, PathBuf, bool)>>>;

pub struct Editor {
    settings: Settings,
    hotkeys: Rc<Hotkeys>,
    /// Every change applies at once.
    immediate: bool,
    draft: [Option<Hotkey>; 2],
    known: [Hotkey; 2],
    selects_window: bool,
    folders: [PathBuf; 2],
    changed_folders: [bool; 2],
    missing: [bool; 2],
    desktop: PathBuf,
    loading: Task<Loaded>,
    wants_load: bool,
    /// Chosen folders and whether files can be created in them.
    answers: Answers,
    problem: Option<Problem>,
}

impl Editor {
    pub fn new(settings: Settings, hotkeys: Rc<Hotkeys>, immediate: bool) -> Self {
        let known = hotkeys.values();
        Self {
            settings,
            immediate,
            draft: known.map(Some),
            known,
            selects_window: true,
            folders: Default::default(),
            changed_folders: [false; 2],
            missing: [false; 2],
            desktop: PathBuf::new(),
            loading: Task::default(),
            wants_load: true,
            answers: Answers::default(),
            problem: None,
            hotkeys,
        }
    }

    /// Reads everything again, because the dialog and the page can both change it.
    pub fn reload(&mut self) {
        self.wants_load = true;
        self.draft = self.hotkeys.values().map(Some);
        self.known = self.hotkeys.values();
        self.problem = None;
    }

    fn update(&mut self, waker: &Waker) {
        if self.immediate && self.known != self.hotkeys.values() {
            self.reload();
        }
        if std::mem::take(&mut self.wants_load) {
            let settings = self.settings.clone();
            self.loading.start(waker, move || {
                let folders = FOLDERS.map(|kind| settings.chosen_folder(kind));
                let missing = [!folders[0].is_dir(), !folders[1].is_dir()];
                Loaded { folders, missing, desktop: desktop(), selects_window: settings.selects_window() }
            });
        }
        if let Some(loaded) = self.loading.poll() {
            (self.folders, self.missing) = (loaded.folders, loaded.missing);
            (self.desktop, self.selects_window) = (loaded.desktop, loaded.selects_window);
        }
        let answers = std::mem::take(&mut *self.answers.lock().unwrap_or_else(|e| e.into_inner()));
        for (index, folder, writable) in answers {
            if writable {
                self.set_folder(index, folder);
            } else {
                self.problem = Some(Problem::NotWritable(folder));
            }
        }
    }

    fn set_folder(&mut self, index: usize, folder: PathBuf) {
        if matches!(self.problem, Some(Problem::NotWritable(_))) {
            self.problem = None;
        }
        if self.immediate {
            self.settings.save_folder(FOLDERS[index], &folder);
        } else {
            self.changed_folders[index] = true;
        }
        self.folders[index] = folder;
        self.missing[index] = false;
    }

    fn apply_hotkeys(&mut self) -> bool {
        let [Some(shot), Some(record)] = self.draft else { return false };
        self.problem = if shot == record {
            Some(Problem::Same)
        } else {
            self.hotkeys
                .change([shot, record])
                .err()
                .map(|kind| Problem::InUse(kind, if kind == HotkeyKind::Screenshot { shot } else { record }))
        };
        self.known = self.hotkeys.values();
        self.problem.is_none()
    }

    /// Saves everything. False when something is wrong, which is shown then.
    pub fn apply(&mut self) -> bool {
        if !self.apply_hotkeys() {
            return false;
        }
        self.settings.save_selects_window(self.selects_window);
        for (index, kind) in FOLDERS.into_iter().enumerate() {
            if self.changed_folders[index] {
                self.settings.save_folder(kind, &self.folders[index]);
            }
        }
        true
    }

    fn pick_folder(&self, ui: &Ui<'_>, index: usize) {
        let (owner, waker, answers) = (ui.hwnd(), ui.waker().clone(), self.answers.clone());
        let current = self.folders[index].clone();
        defer(move || {
            let query = FileQuery { title: t("CapPickFolder"), folder: Some(&current), ..Default::default() };
            let Some(folder) = pick_folder(Some(owner), &query) else { return };
            std::thread::spawn(move || {
                let writable = is_writable(&folder);
                answers.lock().unwrap_or_else(|e| e.into_inner()).push((index, folder, writable));
                waker.wake();
            });
        });
    }

    /// Draws two cards and returns their height.
    pub fn ui(&mut self, ui: &mut Ui<'_>, area: Rect) -> f32 {
        let waker = ui.waker().clone();
        self.update(&waker);
        let c = ui.colors;
        let is_wide = area.w - 32.0 >= WIDE;
        let row_height = if is_wide { ROW } else { 78.0 };
        let mut used = 0.0;

        if let Some(problem) = &self.problem {
            let height = ui.notice(area, icons::WARNING, &problem.text(), c.danger.fade(0.14), c.danger_text);
            used += height + 12.0;
        }

        // Shortcuts.
        let hint_style = SMALL.wrapped();
        let hint = t("ShotHotkeyHint");
        let hint_height = ui.measure(hint, &hint_style, area.w - 32.0).h;
        let height = 44.0 + 2.0 * row_height + ROW + hint_height + 24.0;
        let mut inside = ui.card(rect(area.x, area.y + used, area.w, height), 1.0).inset_xy(15.0, 0.0);
        ui.label(inside.cut_top(42.0), t("HotkeysTitle"), TITLE, c.text);
        let rows = [
            ("ShotHotkeyLabel", "ShotHotkeyDefault", icons::CROP),
            ("RecordHotkeyLabel", "RecordHotkeyDefault", icons::VIDEO),
        ];
        let field = hotkey_field_width(ui);
        let default = rows.iter().map(|r| ui.button_width(t(r.1), None)).fold(0.0, f32::max);
        for (index, (name, default_text, icon)) in rows.into_iter().enumerate() {
            let hint = if self.hotkeys.working(KINDS[index]).is_some() { "" } else { t("CapShortcutUsed") };
            let mut place = row(ui, &mut inside, icon, t(name), hint, field + 8.0 + default, is_wide);
            let button = place.cut_right(default);
            place.cut_right(8.0);
            let before = self.draft[index];
            let response = hotkey_field(ui, name, place, t(name), &mut self.draft[index], false);
            if response.refused {
                self.problem = Some(Problem::NotAllowed);
            }
            let first = KINDS[index].default_value();
            let is_default = self.draft[index] == Some(first);
            if ui
                .enabled(!is_default, |ui| {
                    ui.button(default_text, button, None, t(default_text), ButtonKind::Secondary)
                })
                .clicked
            {
                self.draft[index] = Some(first);
            }
            if self.draft[index] != before {
                self.problem = None;
                if self.immediate {
                    self.apply_hotkeys();
                }
            }
        }
        let line = inside.cut_top(ROW);
        ui.separator(line);
        let place = rect(line.x + 38.0, line.y, line.w - 38.0, line.h);
        let icon = rect(line.x, line.y, 24.0, line.h).centered(19.0, 19.0);
        crate::symbols::WINDOW.draw(ui.scene, icon, c.text_secondary);
        let mut selects = self.selects_window;
        let mut text = place;
        let toggle = text.cut_right(44.0).centered(44.0, CONTROL_HEIGHT);
        text.cut_right(16.0);
        ui.paragraph_centered(text, t("ShotSelectWindow"));
        if ui.toggle("selects-window", toggle, &mut selects, t("ShotSelectWindow")) {
            self.selects_window = selects;
            if self.immediate {
                self.settings.save_selects_window(selects);
            }
        }
        ui.separator(inside);
        inside.cut_top(12.0);
        ui.paragraph(inside, hint, hint_style, c.text_muted);
        used += height + 16.0;

        // Folders.
        let hint = t("SaveFolderHint");
        let hint_height = ui.measure(hint, &hint_style, area.w - 32.0).h;
        let height = 44.0 + 2.0 * row_height + hint_height + 24.0;
        let mut inside = ui.card(rect(area.x, area.y + used, area.w, height), 1.0).inset_xy(15.0, 0.0);
        ui.label(inside.cut_top(42.0), t("SaveFolderTitle"), TITLE, c.text);
        let (change, default) = (t("SaveFolderChange"), t("SaveFolderDefault"));
        let widths = [ui.button_width(change, None), ui.button_width(default, None)];
        let names = [("SaveFolderScreenshots", icons::CROP), ("SaveFolderRecordings", icons::VIDEO)];
        for (index, (name, icon)) in names.into_iter().enumerate() {
            let path = self.folders[index].to_string_lossy().into_owned();
            let is_desktop = eq_ignore_case(&path, &self.desktop.to_string_lossy());
            let hint = if self.missing[index] { tf!("CapFolderMissingFmt", &path) } else { path };
            let width = widths[0] + if is_desktop { 0.0 } else { widths[1] + 8.0 };
            let mut place = if is_wide {
                row(ui, &mut inside, icon, t(name), &hint, width, true)
            } else {
                folder_row(ui, &mut inside, icon, t(name), &hint, width)
            };
            let button = place.cut_right(widths[0]);
            let response = ui.button(("change", index), button, None, change, ButtonKind::Secondary);
            ui.name_last(&format!("{}: {change}", t(name)));
            if response.clicked {
                self.pick_folder(ui, index);
            }
            place.cut_right(8.0);
            if !is_desktop {
                let response = ui.button(("desktop", index), place, None, default, ButtonKind::Secondary);
                ui.name_last(&format!("{}: {default}", t(name)));
                if response.clicked {
                    self.set_folder(index, self.desktop.clone());
                }
            }
        }
        ui.separator(inside);
        inside.cut_top(12.0);
        ui.paragraph(inside, hint, hint_style, c.text_muted);
        used + height
    }
}

trait Centered {
    fn paragraph_centered(&mut self, area: Rect, text: &str);
}

impl Centered for Ui<'_> {
    /// Body text that may need two lines.
    fn paragraph_centered(&mut self, area: Rect, text: &str) {
        let style = BODY.wrapped();
        let height = self.measure(text, &style, area.w).h;
        let color = self.colors.text;
        self.paragraph(area.centered(area.w, height + 1.0), text, style, color);
    }
}

/// Icon, name and explanation. Returns the place of the control: at the right, or below when there is little room.
fn row(ui: &mut Ui<'_>, inside: &mut Rect, icon: &'static str, name: &str, hint: &str, width: f32, wide: bool) -> Rect {
    let c = ui.colors;
    let mut row = inside.cut_top(if wide { ROW } else { 78.0 });
    ui.separator(row);
    if wide {
        ui.icon(row.cut_left(24.0), icon, 17.0, c.text_secondary);
        row.cut_left(14.0);
        let control = row.cut_right(width).centered(width, CONTROL_HEIGHT);
        row.cut_right(16.0);
        if hint.is_empty() {
            ui.label(row, name, BODY, c.text);
        } else {
            let mut text = row.centered(row.w, 38.0);
            ui.label(text.cut_top(20.0), name, BODY, c.text);
            ui.label(text, hint, SMALL, c.text_muted);
        }
        return control;
    }
    row.cut_top(6.0);
    let mut line = row.cut_top(26.0);
    ui.icon(line.cut_left(24.0), icon, 17.0, c.text_secondary);
    line.cut_left(14.0);
    let used = ui.measure(name, &BODY, 0.0).w + 12.0;
    ui.label(line.cut_left(used.min(line.w)), name, BODY, c.text);
    ui.label(line, hint, SMALL, c.text_muted);
    row.cut_left(38.0);
    row.cut_top(2.0);
    rect(row.x, row.y, row.w, CONTROL_HEIGHT)
}

/// The narrow form for folders: the path gets the second line together with the buttons.
fn folder_row(ui: &mut Ui<'_>, inside: &mut Rect, icon: &'static str, name: &str, path: &str, width: f32) -> Rect {
    let mut place = row(ui, inside, icon, name, "", 0.0, false);
    let control = place.cut_right(width);
    place.cut_right(12.0);
    let color = ui.colors.text_muted;
    ui.label(place, path, SMALL, color);
    control
}

// --- The dialog --------------------------------------------------------------------------------------------------

pub struct Dialog {
    editor: Editor,
    window: Option<Window>,
    height: f32,
}

impl Dialog {
    pub fn open(services: &Services, hotkeys: Rc<Hotkeys>, owner: Option<HWND>) -> windows::core::Result<Window> {
        let editor = Editor::new(services.settings.clone(), hotkeys, false);
        let view = Rc::new(RefCell::new(Self { editor, window: None, height: 0.0 }));
        let options = WindowOptions {
            title: t("ShotSettingsTitle").to_string(),
            size: Size { w: 600.0, h: 720.0 },
            min_size: Size { w: 560.0, h: 420.0 },
            resizable: false,
            owner,
            show: false,
            ..WindowOptions::default()
        };
        let window = Window::open(services.window(options), view.clone())?;
        view.borrow_mut().window = Some(window.clone());
        window.show();
        Ok(window)
    }
}

impl View for Dialog {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        let area = title_bar(ui, t("ShotSettingsTitle"), false);
        let mut area = rect(area.x + 16.0, area.y, area.w - 32.0, area.h - 16.0);
        let foot = area.cut_bottom(CONTROL_HEIGHT);
        area.cut_bottom(14.0);
        let editor = &mut self.editor;
        ui.scroll("settings", area, |ui, place| {
            let place = place.inset_xy(2.0, 0.0);
            self.height = editor.ui(ui, rect(place.x, place.y + 2.0, place.w, 0.0)) + 4.0;
            self.height
        });
        let buttons = [
            RowButton::new("cancel", t("ShotSettingsCancel")),
            RowButton::new("save", t("ShotSettingsSave")).primary(),
        ];
        let clicked = ui.dialog_buttons(foot, &buttons);
        let close = if clicked == Some(1) || ui.take_key(|k| k.plain(VK_RETURN)) {
            let applied = self.editor.apply();
            if !applied {
                ui.scroll_into_view("settings", 0.0, 1.0, area.h);
            }
            applied
        } else {
            clicked == Some(0) || ui.take_key(|k| k.plain(VK_ESCAPE))
        };
        if close && let Some(window) = self.window.clone() {
            defer(move || window.close());
        }
    }
}
