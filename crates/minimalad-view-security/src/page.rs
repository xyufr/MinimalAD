//! Header, the switch between the sections, and what they share.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use minimalad_core::i18n::t;
use minimalad_toolkit::dialogs::{self, FileQuery};
use minimalad_toolkit::widgets::{BODY, SMALL};
use minimalad_toolkit::window::Page;
use minimalad_toolkit::{Rect, TextStyle, Ui, defer, rect};

use crate::Antivirus;
use crate::audit::Audit;
use crate::engine::Engine;
use crate::quarantine::Quarantine;
use crate::scan::ScanSection;
use crate::settings::Settings;

pub(crate) const GAP: f32 = 16.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Section {
    #[default]
    Scan,
    Quarantine,
    Engine,
    DevTools,
    Audit,
}

impl Section {
    const ALL: [(Section, &'static str); 5] = [
        (Section::Scan, "TabManualScan"),
        (Section::Quarantine, "TabQuarantine"),
        (Section::Engine, "TabEngineSig"),
        (Section::DevTools, "TabDevOpt"),
        (Section::Audit, "TabWsc"),
    ];
}

/// Something a file dialog was opened for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Pick {
    ScanFile,
    ScanFolder,
    ClamFolder,
    Signatures,
    TrustedFolder,
    MonitoredFolder,
}

/// Paths chosen in dialogs, which run after the frame that asked for them.
#[derive(Clone, Default)]
pub(crate) struct Picker(Rc<RefCell<Vec<(Pick, PathBuf)>>>);

impl Picker {
    pub fn open(&self, ui: &Ui<'_>, what: Pick) {
        let (chosen, waker, owner) = (self.0.clone(), ui.waker().clone(), ui.hwnd());
        defer(move || {
            let filters: Vec<&str> = t("DialogImportSigFilter").split('|').collect();
            let filters: Vec<(&str, &str)> =
                filters.chunks(2).filter_map(|f| Some((*f.first()?, *f.get(1)?))).collect();
            let (title, folder) = match what {
                Pick::ScanFile => ("DialogSelectFile", false),
                Pick::ScanFolder => ("DialogSelectFolder", true),
                Pick::ClamFolder => ("SecClamPick", true),
                Pick::Signatures => ("DialogImportSig", false),
                Pick::TrustedFolder => ("DialogSelectDevDir", true),
                Pick::MonitoredFolder => ("DialogSelectMonDir", true),
            };
            let mut query = FileQuery { title: t(title), ..Default::default() };
            if what == Pick::Signatures {
                query.filters = &filters;
            }
            let path = if folder {
                dialogs::pick_folder(Some(owner), &query)
            } else {
                dialogs::open_file(Some(owner), &query)
            };
            if let Some(path) = path {
                chosen.borrow_mut().push((what, path));
                waker.wake();
            }
        });
    }
}

pub struct AntivirusPage {
    antivirus: Rc<Antivirus>,
    section: Section,
    picker: Picker,
    scan: ScanSection,
    quarantine: Quarantine,
    settings: Settings,
    engine: Engine,
    audit: Audit,
}

impl AntivirusPage {
    pub fn new(antivirus: Rc<Antivirus>) -> Self {
        Self {
            antivirus,
            section: Section::default(),
            picker: Picker::default(),
            scan: ScanSection::default(),
            quarantine: Quarantine::default(),
            settings: Settings::default(),
            engine: Engine::default(),
            audit: Audit::default(),
        }
    }

    /// Switches to a section, for links from other pages.
    pub fn show(&mut self, section: Section) {
        self.section = section;
    }

    fn take_picked(&mut self, ui: &Ui<'_>) {
        let picked = std::mem::take(&mut *self.picker.0.borrow_mut());
        for (what, path) in picked {
            let text = path.to_string_lossy();
            match what {
                Pick::ScanFile | Pick::ScanFolder => self.antivirus.scan(&path),
                Pick::ClamFolder => self.settings.edit.clam_folder = text.into_owned(),
                Pick::Signatures => self.engine.import(ui, &self.antivirus, path),
                Pick::TrustedFolder => {
                    minimalad_core::text::add_unique(&mut self.settings.edit.trusted, &text);
                }
                Pick::MonitoredFolder => {
                    minimalad_core::text::add_unique(&mut self.settings.edit.monitored, &text);
                }
            }
        }
    }
}

impl Page for AntivirusPage {
    fn ui(&mut self, ui: &mut Ui<'_>, area: Rect) {
        let c = ui.colors;
        let mut area = area;
        // Before anything else, so that choices are added to what is current.
        self.settings.update(&self.antivirus);
        self.take_picked(ui);
        if self.antivirus.show_scan.take() {
            self.section = Section::Scan;
        }

        let mut head = area.cut_top(46.0);
        ui.label(head.cut_top(26.0), t("ShellNavAntivirus"), TextStyle::size(20.0).weight(600), c.text);
        ui.label(head, t("SecPageText"), BODY, c.text_secondary);
        area.cut_top(12.0);

        let names = Section::ALL.map(|(_, key)| t(key));
        let widest = names.iter().map(|n| ui.measure(n, &SMALL.weight(600), 0.0).w).fold(0.0, f32::max);
        let width = ((widest + 28.0) * names.len() as f32 + 6.0).min(area.w);
        let bar = area.cut_top(36.0);
        let selected = Section::ALL.iter().position(|(s, _)| *s == self.section).unwrap_or(0);
        let place = rect(bar.x, bar.y, width, bar.h);
        if let Some(index) = ui.segmented("security-section", place, t("SecTabsName"), &names, selected) {
            self.section = Section::ALL[index].0;
        }
        area.cut_top(GAP);

        match self.section {
            Section::Scan => self.scan.ui(ui, area, &self.antivirus, &self.picker),
            Section::Quarantine => self.quarantine.ui(ui, area, &self.antivirus),
            Section::Engine => self.engine.ui(ui, area, &self.antivirus, &mut self.settings, &self.picker),
            Section::DevTools => self.settings.ui(ui, area, &self.antivirus, &self.picker),
            Section::Audit => self.audit.ui(ui, area, &self.antivirus),
        }
    }

    fn visible(&mut self, visible: bool) {
        if !visible {
            self.quarantine.release();
            self.audit.release();
        }
    }

    fn is_busy(&self) -> bool {
        self.antivirus.is_scanning() || self.quarantine.is_working()
    }
}

/// Cards below each other in a page that scrolls when it is too tall.
pub(crate) struct Stack {
    area: Rect,
    y: f32,
}

impl Stack {
    pub fn new(place: Rect) -> Self {
        // Shadows need a little room at the edges of the scrolled area.
        Self { area: place.inset_xy(2.0, 0.0), y: place.y + 2.0 }
    }
    pub fn width(&self) -> f32 {
        self.area.w
    }
    pub fn next(&mut self, height: f32) -> Rect {
        let place = rect(self.area.x, self.y, self.area.w, height);
        self.y += height + GAP;
        place
    }
    /// The height of everything, for `Ui::scroll`.
    pub fn used(&self, place: Rect) -> f32 {
        self.y - GAP + 8.0 - place.y
    }
}

/// Height of a wrapped text.
pub(crate) fn text_height(ui: &Ui<'_>, text: &str, style: TextStyle, width: f32) -> f32 {
    ui.measure(text, &style.wrapped(), width).h
}
