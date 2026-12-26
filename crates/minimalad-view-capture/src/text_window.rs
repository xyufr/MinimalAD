//! Shows the text found in a picture.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use minimalad_capture::Bitmap;
use minimalad_core::i18n::t;
use minimalad_core::tf;
use minimalad_ocr::{Language, OcrError, choose_language};
use minimalad_toolkit::widgets::{BODY, CARD_RADIUS, CONTROL_HEIGHT, RowButton, SMALL};
use minimalad_toolkit::{Id, Size, Task, Ui, View, Window, WindowOptions, icons, rect};
use windows::Win32::UI::Input::KeyboardAndMouse::VK_ESCAPE;

use crate::frame::title_bar;
use crate::services::Services;
use crate::text_area::{Look, TextArea};

enum State {
    Loading,
    NoLanguage,
    Failed(String),
    Done,
}

pub struct TextWindow {
    services: Services,
    image: Bitmap,
    window: Option<Window>,
    languages: Vec<Language>,
    chosen: usize,
    state: State,
    text: TextArea,
    copied: bool,
    copy_error: Option<String>,
    load: Task<Result<Vec<Language>, OcrError>>,
    run: Task<Result<String, OcrError>>,
    cancel: Arc<AtomicBool>,
}

const LINE_HEIGHT: f32 = 19.0;

impl TextWindow {
    pub fn open(services: Services, image: Bitmap) -> windows::core::Result<Window> {
        let view = Rc::new(RefCell::new(Self {
            services,
            image,
            window: None,
            languages: Vec::new(),
            chosen: 0,
            state: State::Loading,
            text: TextArea::default(),
            copied: false,
            copy_error: None,
            load: Task::default(),
            run: Task::default(),
            cancel: Arc::default(),
        }));
        let options = WindowOptions {
            title: t("ShotOcrTitle").to_string(),
            size: Size { w: 560.0, h: 440.0 },
            min_size: Size { w: 420.0, h: 300.0 },
            topmost: true,
            show: false,
            ..WindowOptions::default()
        };
        let window = Window::open(view.borrow().services.window(options), view.clone())?;
        {
            let mut me = view.borrow_mut();
            me.window = Some(window.clone());
            let languages = me.services.languages.clone();
            me.load.start(&window.waker(), move || languages());
        }
        window.show();
        Ok(window)
    }

    fn start(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        self.run.abandon();
        let (Some(language), Some(window)) = (self.languages.get(self.chosen), &self.window) else { return };
        self.cancel = Arc::default();
        self.state = State::Loading;
        (self.copied, self.copy_error) = (false, None);
        let (cancel, image, tag) = (self.cancel.clone(), self.image.clone(), language.tag.clone());
        let recognize = self.services.recognize.clone();
        self.run.start(&window.waker(), move || recognize(&image, &tag, &cancel));
    }

    fn copy(&mut self, hwnd: isize) {
        let text = self.text.text().replace('\n', "\r\n");
        match (self.services.copy_text)(hwnd, &text) {
            Ok(()) => (self.copied, self.copy_error) = (true, None),
            Err(e) => self.copy_error = Some(tf!("ShotOcrCopyFailedFmt", e.to_string())),
        }
    }
}

impl View for TextWindow {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        let c = ui.colors;
        let mut area = title_bar(ui, t("ShotOcrTitle"), true);
        area = rect(area.x + 16.0, area.y, area.w - 32.0, area.h - 16.0);

        let mut head = area.cut_top(CONTROL_HEIGHT);
        area.cut_top(12.0);
        let label = t("ShotOcrLanguage");
        let width = ui.measure(label, &BODY, 0.0).w + 10.0;
        ui.label(head.cut_left(width), label, BODY, c.text_secondary);
        let names: Vec<&str> = self.languages.iter().map(|l| l.native_name.as_str()).collect();
        let combo = head.cut_left(ui.combo_width(&names, false).clamp(160.0, (area.w - width).max(160.0)));
        let choice = ui.enabled(names.len() > 1, |ui| ui.combo("language", combo, label, &names, self.chosen));
        ui.tooltip("language-hint", combo, t("ShotOcrLanguageHint"));
        if let Some(index) = choice.filter(|i| *i != self.chosen) {
            self.chosen = index;
            self.services.settings.save_ocr_language(&self.languages[index].tag);
            self.start();
        }

        let mut foot = area.cut_bottom(CONTROL_HEIGHT);
        area.cut_bottom(12.0);
        let copy = t(if self.copied { "ShotColorCopied" } else { "ShotOcrCopyAll" });
        let icon = if self.copied { icons::CHECK } else { icons::COPY };
        let ready = matches!(self.state, State::Done) && !self.text.text().is_empty();
        let buttons =
            [RowButton::new("close", t("ShotClose")), RowButton::new("copy", copy).icon(icon).primary().enabled(ready)];
        match ui.dialog_buttons(foot, &buttons) {
            Some(0) => self.close_soon(),
            Some(1) => self.copy(ui.hwnd().0 as isize),
            _ => {}
        }
        let used: f32 = buttons.iter().map(|b| ui.button_width(b.text, b.icon).max(88.0) + 8.0).sum();
        foot.cut_right(used);
        if let Some(error) = &self.copy_error {
            ui.label(foot, error, SMALL, c.danger_text);
        }

        ui.scene.rounded(area, CARD_RADIUS, c.card, Some((1.0, c.card_border)));
        let inside = area.inset_xy(14.0, 10.0);
        match &self.state {
            State::Loading => ui.loading(area, t("ShotOcrRunning")),
            State::NoLanguage => ui.empty_state(area, icons::GLOBE, t("ShotOcrNoLanguage")),
            State::Failed(text) => ui.empty_state(area, icons::WARNING, text),
            State::Done if self.text.text().is_empty() && !self.copied && ui.focus() != Some(Id::new("text")) => {
                ui.empty_state(area, icons::TEXT, t("ShotOcrEmpty"));
            }
            State::Done => {
                let look = Look {
                    style: BODY.top(),
                    color: c.text,
                    selection: c.accent.fade(0.3),
                    line_height: LINE_HEIGHT,
                    wrap: true,
                };
                let text = &mut self.text;
                let mut moved = None;
                let before = text.text().len();
                ui.scroll("text-scroll", inside, |ui, place| {
                    text.layout(&ui.text_engine().clone(), place.w, &look);
                    let height = text.height(&look);
                    let place = rect(place.x, place.y, place.w, height.max(inside.h));
                    moved = text.ui(ui, Id::new("text"), place, t("ShotOcrTitle"), &look, false);
                    if let Some(at) = &moved {
                        ui.scroll_into_view("text-scroll", at.start, at.end, inside.h);
                    }
                    height
                });
                if before != text.text().len() {
                    self.copied = false;
                }
            }
        }
        if ui.take_key(|k| k.plain(VK_ESCAPE)) {
            self.close_soon();
        }
    }

    fn wake(&mut self) {
        match self.load.poll() {
            Some(Ok(languages)) => {
                self.languages = languages;
                let tags: Vec<&str> = self.languages.iter().map(|l| l.tag.as_str()).collect();
                let saved = self.services.settings.ocr_language();
                let chosen =
                    choose_language(&tags, saved.as_deref()).and_then(|tag| tags.iter().position(|t| *t == tag));
                match chosen {
                    Some(chosen) => {
                        self.chosen = chosen;
                        self.start();
                    }
                    None => self.state = State::NoLanguage,
                }
            }
            Some(Err(e)) => self.state = State::Failed(tf!("ShotOcrFailedFmt", e.to_string())),
            None => {}
        }
        match self.run.poll() {
            Some(Ok(text)) => {
                self.text = TextArea::new(text.trim_end());
                self.state = State::Done;
            }
            Some(Err(OcrError::Canceled)) | None => {}
            Some(Err(OcrError::NoRecognizer(_))) => self.state = State::NoLanguage,
            Some(Err(e)) => self.state = State::Failed(tf!("ShotOcrFailedFmt", e.to_string())),
        }
    }

    fn destroyed(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

impl TextWindow {
    fn close_soon(&self) {
        if let Some(window) = self.window.clone() {
            minimalad_toolkit::defer(move || window.close());
        }
    }
}
