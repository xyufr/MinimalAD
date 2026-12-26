//! Version, what the program is and is not, and where to find more.

use std::rc::Rc;

use minimalad_core::i18n::t;
use minimalad_core::{paths, tf};
use minimalad_toolkit::widgets::{BODY, SMALL, TITLE};
use minimalad_toolkit::window::Page;
use minimalad_toolkit::{Rect, TextStyle, Ui, icons, rect};

use crate::app::App;
use crate::shell::{PageId, page_header};

const PROJECT: &str = "https://github.com/xyufr/MinimalAD";

pub struct AboutPage {
    app: Rc<App>,
}

impl AboutPage {
    pub fn new(app: Rc<App>) -> Self {
        Self { app }
    }
}

impl Page for AboutPage {
    fn ui(&mut self, ui: &mut Ui<'_>, area: Rect) {
        let c = ui.colors;
        let mut area = area;
        page_header(ui, &mut area, PageId::About.title(), t("ShellAboutText"), 0.0);
        ui.scroll("about", area, |ui, place| {
            let place = place.inset_xy(2.0, 0.0);
            let mut y = place.y + 2.0;

            let mut inside = ui.card(rect(place.x, y, place.w, 104.0), 20.0);
            let logo = inside.cut_left(64.0);
            ui.logo(logo);
            inside.cut_left(18.0);
            ui.label(inside.cut_top(30.0), "MinimalAD", TextStyle::size(20.0).weight(600), c.text);
            let version = tf!("ShellAboutVersionFmt", minimalad_core::VERSION);
            ui.label(inside.cut_top(20.0), version, BODY, c.text_secondary);
            y += 104.0 + 16.0;

            for (title, key, icon) in [
                ("ShellAboutScopeTitle", "ShellAboutScope", icons::SHIELD),
                ("ShellAboutPrivacyTitle", "ShellAboutPrivacy", icons::LOCK),
                ("ShellAboutSigningTitle", "ShellAboutSigning", icons::WARNING),
            ] {
                let text = t(key);
                let height = ui.measure(text, &BODY.wrapped(), place.w - 72.0).h;
                let mut inside = ui.card(rect(place.x, y, place.w, height + 62.0), 16.0);
                ui.icon(rect(inside.x, inside.y, 24.0, 24.0), icon, 17.0, c.accent_text);
                inside.cut_left(40.0);
                ui.label(inside.cut_top(26.0), t(title), TITLE, c.text);
                inside.cut_top(4.0);
                ui.paragraph(inside, text, BODY, c.text_secondary);
                y += height + 62.0 + 16.0;
            }

            let mut inside = ui.card(rect(place.x, y, place.w, 116.0), 16.0);
            let logs = paths::logs_dir(&paths::data_root()).display().to_string();
            for (id, text, target) in [
                ("project", t("ShellAboutProject"), PROJECT),
                ("licenses", t("ShellAboutIssues"), "https://github.com/xyufr/MinimalAD/issues"),
                ("logs", t("ShellAboutLogs"), logs.as_str()),
            ] {
                let line = inside.cut_top(28.0);
                let width = ui.measure(text, &BODY, 0.0).w + 4.0;
                if ui.link(id, rect(line.x, line.y, width, line.h), text) && !minimalad_win32::shell::open(target) {
                    self.app.set_status(target);
                }
                let rest = rect(line.x + width + 12.0, line.y, line.w - width - 12.0, line.h);
                ui.label(rest, target, SMALL, c.text_muted);
            }
            y + 116.0 + 6.0 - place.y
        });
    }
}
