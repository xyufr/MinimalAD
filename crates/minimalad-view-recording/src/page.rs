//! The page "Screen recording" of the main window.

use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use minimalad_core::i18n::t;
use minimalad_core::tf;
use minimalad_recording::{FrameRate, MouseEffect, settings};
use minimalad_toolkit::dialogs::{FileQuery, pick_folder};
use minimalad_toolkit::widgets::{BODY, CONTROL_HEIGHT, SMALL, TITLE};
use minimalad_toolkit::{
    Align, ButtonKind, Column, Id, Page, Prompt, PromptKind, Rect, TableState, Task, TextStyle, Ui, Waker, defer,
    icons, rect,
};

use crate::bar::effect_name;
use crate::library::{self, Video};
use crate::{Phase, RecordingUi, open_later, texts};

const ROW: f32 = 54.0;
const GAP: f32 = 16.0;
const LIST_HEAD: f32 = 44.0;
const LIST_LEAST: f32 = 250.0;
/// The same for a list that only shows a short message, which is then visible without scrolling.
const MESSAGE_LEAST: f32 = 150.0;

/// What the page needs from the application.
pub struct PageHost {
    /// The button for the next step, see [`RecordingUi::toggle`]. The application hides its window here, and shows
    /// the finished video.
    pub toggle: Rc<dyn Fn()>,
    /// The global shortcut as the user reads it, such as `Ctrl+F1`; `None` while it does not work. Called per frame.
    pub shortcut: Rc<dyn Fn() -> Option<String>>,
    /// Opens the settings that contain the shortcut.
    pub open_shortcuts: Rc<dyn Fn()>,
}

enum List {
    Loading,
    Ready(Vec<Video>),
    Failed(String),
}

/// The save folder, read once and not per frame.
#[derive(Default)]
struct Folder {
    chosen: PathBuf,
    is_missing: bool,
    is_desktop: bool,
}

struct Loaded {
    folder: Folder,
    videos: std::io::Result<Vec<Video>>,
}

pub struct RecordingPage {
    recording: Rc<RecordingUi>,
    host: PageHost,
    folder: Folder,
    list: List,
    job: Task<Loaded>,
    wants_list: bool,
    was_active: bool,
    table: TableState,
    message: Option<Prompt>,
    /// Results of dialogs, which run after the event.
    answers: std::sync::Arc<std::sync::Mutex<Vec<Answer>>>,
}

enum Answer {
    Folder(PathBuf),
    NotWritable(PathBuf),
    Gone,
}

fn load() -> Loaded {
    let chosen = settings::chosen_folder();
    let is_missing = !chosen.is_dir();
    let desktop = settings::desktop();
    let is_desktop = minimalad_core::text::eq_ignore_case(&chosen.to_string_lossy(), &desktop.to_string_lossy());
    let videos = library::list(if is_missing { &desktop } else { &chosen });
    Loaded { folder: Folder { chosen, is_missing, is_desktop }, videos }
}

impl RecordingPage {
    pub fn new(recording: Rc<RecordingUi>, host: PageHost) -> Self {
        Self {
            recording,
            host,
            folder: Folder::default(),
            list: List::Loading,
            job: Task::default(),
            wants_list: true,
            was_active: false,
            table: TableState::default(),
            message: None,
            answers: Default::default(),
        }
    }

    fn update(&mut self, waker: &Waker) {
        let is_active = self.recording.is_active();
        // A recording has ended, so there may be a new video.
        self.wants_list |= self.was_active && !is_active;
        self.was_active = is_active;
        let answers = std::mem::take(&mut *self.answers.lock().unwrap_or_else(|e| e.into_inner()));
        for answer in answers {
            match answer {
                Answer::Folder(folder) => {
                    settings::save_folder(&folder);
                    self.wants_list = true;
                }
                Answer::NotWritable(folder) => {
                    let text = tf!("SaveFolderNotWritableFmt", folder.to_string_lossy().into_owned());
                    self.message = Some(Prompt::message(PromptKind::Warning, t("RecUiFolder"), text, t("ShellOk")));
                }
                Answer::Gone => {
                    let text = t("RecUiGone");
                    self.message = Some(Prompt::message(PromptKind::Warning, t("RecUiRecent"), text, t("ShellOk")));
                    self.wants_list = true;
                }
            }
        }
        if let Some(loaded) = self.job.poll() {
            self.folder = loaded.folder;
            self.table.clear_selection();
            self.list = match loaded.videos {
                Ok(videos) => List::Ready(videos),
                Err(error) => List::Failed(error.to_string()),
            };
        }
        if self.wants_list && !self.job.is_running() {
            self.wants_list = false;
            self.job.start(waker, load);
        }
    }

    fn header(&mut self, ui: &mut Ui<'_>, area: &mut Rect) {
        let c = ui.colors;
        let phase = self.recording.phase();
        let (button, icon) = match phase {
            Phase::Idle | Phase::Choosing => (t("RecUiNew"), icons::VIDEO),
            Phase::Ready => (t("RecUiStartNow"), icons::PLAY),
            _ => (t("TrayStopRecord"), icons::STOP),
        };
        let mut head = area.cut_top(46.0);
        let width = ui.button_width(button, Some(icon));
        let place = head.cut_right(width);
        head.cut_right(GAP);
        let is_enabled = matches!(phase, Phase::Idle | Phase::Ready | Phase::Recording);
        let place = rect(place.x, place.y + 4.0, place.w, CONTROL_HEIGHT);
        let kind = if phase == Phase::Recording { ButtonKind::Danger } else { ButtonKind::Primary };
        if ui.enabled(is_enabled, |ui| ui.button("record", place, Some(icon), button, kind)).clicked {
            let toggle = self.host.toggle.clone();
            defer(move || toggle());
        }
        ui.label(head.cut_top(26.0), t("ShellNavRecording"), TextStyle::size(20.0).weight(600), c.text);
        let text = match phase {
            Phase::Idle => t("RecUiSubtitle").into(),
            Phase::Choosing => t("RecUiChoosing").into(),
            Phase::Ready => t("RecUiReadyText").into(),
            Phase::Saving => t("RecordSaving").into(),
            Phase::Canceling => t("RecordCanceling").into(),
            Phase::Recording => {
                let elapsed = self.recording.elapsed().unwrap_or_default();
                ui.repaint_after(Duration::from_millis(500));
                if elapsed.is_zero() {
                    t("RecUiStarting").to_owned()
                } else if self.recording.is_paused() {
                    tf!("RecUiPausedFmt", texts::clock(elapsed))
                } else {
                    tf!("RecUiRunningFmt", texts::clock(elapsed))
                }
            }
        };
        ui.label(head, text, BODY, c.text_secondary);
        area.cut_top(12.0);
    }

    fn options(&mut self, ui: &mut Ui<'_>, area: Rect) -> f32 {
        let height = 44.0 + 5.0 * ROW + 4.0;
        let mut inside = ui.card(rect(area.x, area.y, area.w, height), 1.0).inset_xy(16.0, 0.0);
        let color = ui.colors.text;
        ui.label(inside.cut_top(42.0), t("RecUiOptions"), TITLE, color);
        let recording = self.recording.clone();

        // The format is chosen when a recording starts.
        let names = [t("RecUiFps30"), t("RecUiFps60")];
        let place = row(ui, &mut inside, icons::SPEED, t("RecUiFrameRate"), t("RecUiFrameRateHint"), 160.0);
        let is_free = recording.phase() != Phase::Recording;
        let selected = usize::from(recording.frame_rate() == FrameRate::Fps60);
        let choice = ui.enabled(is_free, |ui| ui.segmented("page-fps", place, t("RecUiFrameRate"), &names, selected));
        if let Some(i) = choice {
            recording.set_frame_rate(if i == 1 { FrameRate::Fps60 } else { FrameRate::Fps30 });
        }

        let place = row(ui, &mut inside, icons::SOUND, t("RecUiSound"), t("RecUiSoundHint"), 44.0);
        let mut on = recording.sound();
        if ui.toggle("page-sound", place, &mut on, t("RecUiSound")) {
            recording.set_sound(on);
        }

        const EFFECTS: [MouseEffect; 3] = [MouseEffect::Colors, MouseEffect::Lens, MouseEffect::None];
        let names = EFFECTS.map(effect_name);
        let widest = names.iter().map(|n| ui.measure(n, &SMALL.weight(600), 0.0).w).fold(0.0, f32::max);
        let width = ((widest + 22.0) * 3.0 + 6.0).max(240.0);
        let place = row(ui, &mut inside, icons::MOUSE, t("RecUiMouse"), t("RecUiMouseHint"), width);
        let selected = EFFECTS.iter().position(|e| *e == recording.mouse_effect()).unwrap_or(0);
        if let Some(i) = ui.segmented("page-mouse", place, t("RecUiMouse"), &names, selected) {
            recording.set_mouse_effect(EFFECTS[i]);
        }

        let (change, default) = (t("SaveFolderChange"), t("SaveFolderDefault"));
        let change_width = ui.button_width(change, None);
        let default_width = if self.folder.is_desktop { 0.0 } else { ui.button_width(default, None) + 8.0 };
        let path = self.folder.chosen.to_string_lossy().into_owned();
        let hint = if self.folder.is_missing { tf!("RecUiFolderMissingFmt", &path) } else { path };
        let name = t("RecUiFolder");
        let mut place = row(ui, &mut inside, icons::FOLDER, name, &hint, change_width + default_width);
        if ui.button("folder", place.cut_right(change_width), None, change, ButtonKind::Secondary).clicked {
            self.pick_folder(ui);
        }
        place.cut_right(8.0);
        if default_width > 0.0 && ui.button("desktop", place, None, default, ButtonKind::Secondary).clicked {
            settings::save_folder(&settings::desktop());
            self.wants_list = true;
        }

        let hint = match (self.host.shortcut)() {
            Some(keys) => tf!("RecUiShortcutFmt", keys),
            None => t("RecUiShortcutNone").into(),
        };
        let place = row(ui, &mut inside, icons::EDIT, t("RecordHotkeyLabel"), &hint, change_width);
        let response = ui.button("shortcut", place, None, change, ButtonKind::Secondary);
        ui.name_last(&format!("{}: {change}", t("RecordHotkeyLabel")));
        if response.clicked {
            let open = self.host.open_shortcuts.clone();
            defer(move || open());
        }
        height
    }

    fn pick_folder(&self, ui: &Ui<'_>) {
        let (owner, waker, answers) = (ui.hwnd(), ui.waker().clone(), self.answers.clone());
        let current = self.folder.chosen.clone();
        defer(move || {
            let query = FileQuery { title: t("RecUiPickFolder"), folder: Some(&current), ..Default::default() };
            let Some(folder) = pick_folder(Some(owner), &query) else { return };
            // A network folder can take a while.
            std::thread::spawn(move || {
                let answer =
                    if settings::is_writable(&folder) { Answer::Folder(folder) } else { Answer::NotWritable(folder) };
                answers.lock().unwrap_or_else(|e| e.into_inner()).push(answer);
                waker.wake();
            });
        });
    }

    fn play(&self, ui: &Ui<'_>, video: &Video) {
        let (waker, answers) = (ui.waker().clone(), self.answers.clone());
        open_later(&video.path, move || {
            answers.lock().unwrap_or_else(|e| e.into_inner()).push(Answer::Gone);
            waker.wake();
        });
    }

    fn videos(&mut self, ui: &mut Ui<'_>, area: Rect) {
        let c = ui.colors;
        let mut opened = None;
        let mut shown = None;
        ui.card_filled(area, |ui, mut inside| {
            let mut head = inside.cut_top(LIST_HEAD).inset_xy(15.0, 6.0);
            let open = t("ShellSetOpenFolder");
            let place = head.cut_right(ui.button_width(open, Some(icons::FOLDER_OPEN)));
            if ui.button("open-folder", place, Some(icons::FOLDER_OPEN), open, ButtonKind::Subtle).clicked {
                let folder = if self.folder.is_missing { settings::desktop() } else { self.folder.chosen.clone() };
                defer(move || {
                    minimalad_win32::shell::open(&folder.to_string_lossy());
                });
            }
            head.cut_right(4.0);
            let place = head.cut_right(CONTROL_HEIGHT);
            if ui.icon_button("refresh", place, icons::REFRESH, t("RecUiRefresh"), ButtonKind::Subtle).clicked {
                self.wants_list = true;
            }
            head.cut_right(8.0);
            ui.label(head, t("RecUiRecent"), TITLE, c.text);
            let videos = match &self.list {
                List::Loading => return ui.loading(inside, t("RecUiLoading")),
                List::Failed(error) => {
                    return ui.empty_state(inside, icons::WARNING, &tf!("RecUiListFailedFmt", error));
                }
                List::Ready(videos) if videos.is_empty() => {
                    return ui.empty_state(inside, icons::VIDEO, t("RecUiEmpty"));
                }
                List::Ready(videos) => videos,
            };
            let columns = [
                Column::share(t("RecUiName"), 1.0),
                Column::fixed(t("RecUiDate"), 160.0),
                Column::fixed(t("RecUiSize"), 100.0).end(),
                Column::fixed("", 92.0),
            ];
            let name = t("RecUiRecent");
            let response =
                ui.table("videos", inside, name, &columns, videos.len(), &mut self.table, |ui, i, column, place| {
                    let Some(video) = videos.get(i) else { return };
                    match column {
                        0 => ui.cell_text(place, &video.name, Align::Start),
                        1 => ui.cell_text(place, texts::date(video.modified), Align::Start),
                        2 => ui.cell_text(place, texts::size(video.size), Align::End),
                        _ => {
                            let mut place = place.centered(68.0, 28.0);
                            let play = place.cut_left(32.0);
                            place.cut_left(4.0);
                            let id = Id::from(("play", i));
                            if ui.icon_button(id, play, icons::PLAY, t("RecUiPlay"), ButtonKind::Subtle).clicked {
                                opened = Some(i);
                            }
                            let id = Id::from(("reveal", i));
                            let reveal = place.cut_left(32.0);
                            if ui
                                .icon_button(id, reveal, icons::FOLDER_OPEN, t("DiskReveal"), ButtonKind::Subtle)
                                .clicked
                            {
                                shown = Some(i);
                            }
                        }
                    }
                });
            opened = opened.or(response.activated);
        });
        let List::Ready(videos) = &self.list else { return };
        if let Some(video) = opened.and_then(|i| videos.get(i)) {
            self.play(ui, video);
        }
        if let Some(video) = shown.and_then(|i| videos.get(i)) {
            let path = video.path.clone();
            defer(move || {
                minimalad_win32::shell::show_in_explorer(&path);
            });
        }
    }
}

/// Icon, name and explanation on the left. Returns the place of the control on the right.
fn row(ui: &mut Ui<'_>, inside: &mut Rect, icon: &'static str, name: &str, hint: &str, width: f32) -> Rect {
    let c = ui.colors;
    let mut row = inside.cut_top(ROW);
    ui.separator(row);
    ui.icon(row.cut_left(24.0), icon, 17.0, c.text_secondary);
    row.cut_left(14.0);
    let control = row.cut_right(width).centered(width, CONTROL_HEIGHT);
    row.cut_right(16.0);
    let mut text = row.centered(row.w, 38.0);
    ui.label(text.cut_top(20.0), name, BODY, c.text);
    ui.label(text, hint, SMALL, c.text_muted);
    control
}

impl Page for RecordingPage {
    fn ui(&mut self, ui: &mut Ui<'_>, area: Rect) {
        let waker = ui.waker().clone();
        self.update(&waker);
        let mut area = area;
        self.header(ui, &mut area);
        ui.scroll("recording", area, |ui, place| {
            // Room for the shadows of the cards.
            let place = place.inset_xy(2.0, 0.0);
            let top = place.y + 2.0;
            let options = self.options(ui, rect(place.x, top, place.w, 0.0));
            let used = 2.0 + options + GAP;
            let has_rows = matches!(&self.list, List::Ready(videos) if !videos.is_empty());
            let least = if has_rows { LIST_LEAST } else { MESSAGE_LEAST };
            let height = (area.h - used - 4.0).max(least);
            self.videos(ui, rect(place.x, place.y + used, place.w, height));
            used + height + 4.0
        });
        if let Some(message) = &self.message
            && ui.prompt("recording-message", message).is_some()
        {
            self.message = None;
        }
    }

    fn visible(&mut self, visible: bool) {
        if visible {
            self.wants_list = true;
        } else {
            self.list = List::Loading;
            self.job.abandon();
        }
    }

    fn is_busy(&self) -> bool {
        self.recording.is_active()
    }
}
