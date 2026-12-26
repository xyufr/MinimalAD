//! The main window: title bar, navigation, one page, and the status line.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use minimalad_core::i18n::{self, Language, t};
use minimalad_toolkit::widgets::BODY;
use minimalad_toolkit::window::{Page, TITLE_BAR, View, Window};
use minimalad_toolkit::{ButtonKind, Rect, TextStyle, Theme, Ui, icons, rect, theme};
use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::VK_F5;

use crate::app::App;

const NAVIGATION: f32 = 220.0;
/// Below this width only the icons of the navigation stay.
const NARROW: f32 = 900.0;
const REFRESH: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PageId {
    Overview,
    Performance,
    Antivirus,
    DiskUsage,
    Cleanup,
    Startup,
    Screenshot,
    Recording,
    Settings,
    About,
}

impl PageId {
    pub const ALL: [PageId; 10] = [
        PageId::Overview,
        PageId::Performance,
        PageId::Antivirus,
        PageId::DiskUsage,
        PageId::Cleanup,
        PageId::Startup,
        PageId::Screenshot,
        PageId::Recording,
        PageId::Settings,
        PageId::About,
    ];

    fn icon(self) -> &'static str {
        match self {
            PageId::Overview => icons::HOME,
            PageId::Performance => icons::PULSE,
            PageId::Antivirus => icons::SHIELD,
            PageId::DiskUsage => icons::DISK,
            PageId::Cleanup => icons::TRASH,
            PageId::Startup => icons::POWER,
            PageId::Screenshot => icons::CROP,
            PageId::Recording => icons::VIDEO,
            PageId::Settings => icons::SETTINGS,
            PageId::About => icons::INFO,
        }
    }

    pub fn title(self) -> &'static str {
        t(match self {
            PageId::Overview => "TabOverview",
            PageId::Performance => "TabPerfMonitor",
            PageId::Antivirus => "ShellNavAntivirus",
            PageId::DiskUsage => "TabDiskUsage",
            PageId::Cleanup => "TabCleanup",
            PageId::Startup => "TabStartup",
            PageId::Screenshot => "BtnScreenshot",
            PageId::Recording => "ShellNavRecording",
            PageId::Settings => "ShellNavSettings",
            PageId::About => "ShellNavAbout",
        })
    }

    /// For the command line of the UI checks.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| format!("{p:?}").eq_ignore_ascii_case(name))
    }
}

/// Makes a page when it is first opened.
pub type PageFactory = Box<dyn Fn(PageId) -> Box<dyn Page>>;

pub struct Shell {
    app: Rc<App>,
    make: PageFactory,
    pages: Vec<Option<Box<dyn Page>>>,
    current: PageId,
    is_visible: bool,
    next_refresh: Instant,
    /// Decides what a click on the close button does.
    pub close_exits: Rc<dyn Fn() -> bool>,
    pub on_message: Option<Box<dyn FnMut(u32, WPARAM, LPARAM)>>,
    pub on_frame: Option<Box<dyn FnMut(minimalad_toolkit::Frame)>>,
}

impl Shell {
    pub fn new(app: Rc<App>, make: PageFactory) -> Rc<RefCell<Self>> {
        Rc::new(RefCell::new(Self {
            app,
            make,
            pages: PageId::ALL.iter().map(|_| None).collect(),
            current: PageId::Overview,
            is_visible: false,
            next_refresh: Instant::now(),
            close_exits: Rc::new(|| false),
            on_message: None,
            on_frame: None,
        }))
    }

    /// Whether a page does something that must not be cut off by closing the program.
    pub fn is_busy(&self) -> bool {
        self.pages.iter().flatten().any(|p| p.is_busy())
    }

    fn page(&mut self) -> &mut Box<dyn Page> {
        let id = self.current;
        let (slot, make) = (&mut self.pages[id as usize], &self.make);
        slot.get_or_insert_with(|| make(id))
    }

    pub fn go_to(&mut self, page: PageId) {
        if page != self.current {
            if self.is_visible {
                self.page().visible(false);
            }
            self.current = page;
            if self.is_visible {
                self.page().visible(true);
            }
        }
    }

    fn navigation(&mut self, ui: &mut Ui<'_>, area: Rect, narrow: bool) {
        let mut area = area.inset_xy(10.0, 0.0);
        area.cut_top(4.0);
        // Settings and About stay at the bottom, unless the window is too low.
        let split = area.h >= 40.0 * PageId::ALL.len() as f32 + 12.0;
        let mut bottom = area;
        let mut lower = bottom.cut_bottom(80.0 + 6.0);
        for (index, id) in PageId::ALL.into_iter().enumerate() {
            let place = if split && index >= 8 { lower.cut_top(40.0) } else { area.cut_top(40.0) };
            let place = rect(place.x, place.y, place.w, 38.0);
            let title = id.title();
            if ui.nav_item(("page", index), place, id.icon(), if narrow { "" } else { title }, id == self.current) {
                self.go_to(id);
            }
            ui.name_last(title);
            if narrow {
                ui.tooltip(("page", index), place, title);
            }
        }
    }

    fn title_bar(&mut self, ui: &mut Ui<'_>, area: Rect) {
        let c = ui.colors;
        ui.drag_area(area);
        let mut bar = area;
        let buttons = ui.caption_buttons(
            rect(area.x, 0.0, area.w, 34.0),
            [t("ShellMinimize"), t("ShellMaximize"), t("ShellClose")],
            true,
        );
        bar.cut_right(buttons + 8.0);

        bar.cut_left(16.0);
        let logo = bar.cut_left(28.0).centered(28.0, 28.0);
        ui.logo(logo);
        bar.cut_left(10.0);
        let name = TextStyle::size(14.5).weight(600);
        let width = ui.measure("MinimalAD", &name, 0.0).w + 2.0;
        ui.label(bar.cut_left(width), "MinimalAD", name, c.text);
        bar.cut_left(7.0);
        let version = format!("v{}", minimalad_core::VERSION);
        ui.label(bar.cut_left(46.0), version, TextStyle::size(11.5), c.text_muted);

        // What does not fit loses its text.
        let line = |r: Rect| r.centered(r.w, 30.0);
        let themes = Theme::ALL.map(|x| t(&format!("Theme{}", x.name())));
        let languages = Language::ALL.map(Language::native_name);
        let compact = area.w < 1010.0;
        let wide = |ui: &Ui<'_>, items: &[&str]| if compact { 58.0 } else { ui.combo_width(items, true) };

        // Places from the right, but described from the left: that is the order of the Tab key.
        let theme_place = line(bar.cut_right(wide(ui, &themes)));
        bar.cut_right(6.0);
        let language_place = line(bar.cut_right(wide(ui, &languages)));
        bar.cut_right(6.0);
        let refresh_place = line(bar.cut_right(32.0));
        bar.cut_right(8.0);
        crate::update::title_button(&self.app, ui, &mut bar, compact);

        if ui.icon_button("title-refresh", refresh_place, icons::REFRESH, t("BtnRefresh"), ButtonKind::Subtle).clicked
            || ui.take_key(|k| k.plain(VK_F5))
        {
            self.refresh_all();
        }
        let selected = Language::ALL.iter().position(|x| *x == i18n::current()).unwrap_or(0);
        let name = t("LanguageLabel").trim_end_matches([':', '：', ' ']);
        if let Some(i) =
            ui.combo_with_icon("title-language", language_place, Some(icons::GLOBE), name, &languages, selected)
        {
            self.app.set_language(Language::ALL[i]);
        }
        let selected = Theme::ALL.iter().position(|x| *x == theme::current()).unwrap_or(0);
        if let Some(i) =
            ui.combo_with_icon("title-theme", theme_place, Some(icons::PALETTE), t("ThemeLabel"), &themes, selected)
        {
            self.app.set_theme(Theme::ALL[i]);
        }

        let telemetry = self.app.telemetry.borrow();
        let (fill, color) = match &*telemetry {
            Some(x) if x.service_connected && x.real_time_protection_running => (c.ok, c.ok_text),
            Some(x) if x.service_connected => (c.warn, c.warn_text),
            _ => (c.info, c.info_text),
        };
        drop(telemetry);
        let text = self.app.protection_text();
        let style = TextStyle::size(12.0).weight(600);
        let width = ui.measure(text, &style, 0.0).w + 34.0;
        let room = bar.w - 12.0;
        let place = bar.cut_right(if room >= width { width } else { 26.0 }).centered(f32::MAX, 26.0);
        let place = rect(place.x.max(bar.right()), place.y, if room >= width { width } else { 26.0 }, 26.0);
        ui.scene.rounded(place, 13.0, fill, None);
        ui.icon(rect(place.x + 6.0, place.y, 14.0, place.h), icons::SHIELD, 12.0, color);
        if room >= width {
            ui.label(rect(place.x + 24.0, place.y, place.w - 28.0, place.h), text, style, color);
        } else {
            ui.tooltip("protection", place, text);
        }
    }

    fn refresh_all(&mut self) {
        self.app.refresh_telemetry();
        self.app.load_config();
        self.app.refresh_defender();
        self.page().refresh();
    }

    fn footer(&self, ui: &mut Ui<'_>, area: Rect) {
        let mut area = area.inset_xy(18.0, 0.0);
        let c = ui.colors;
        let style = TextStyle::size(12.0);
        let used = minimalad_win32::process::own_memory().private_bytes as f64 / (1024.0 * 1024.0);
        let memory = minimalad_core::tf!("ShellOwnMemoryFmt", used);
        let width = ui.measure(&memory, &style, 0.0).w + 4.0;
        let place = area.cut_right(width);
        ui.label(place, memory, style.end(), c.text_muted);
        area.cut_right(16.0);
        ui.label(area, self.app.status(), style, c.text_secondary);
    }
}

impl View for Shell {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        if let Some(page) = self.app.go_to.take() {
            self.go_to(page);
        }
        let now = ui.now();
        if now >= self.next_refresh {
            self.next_refresh = now + REFRESH;
            self.app.refresh_telemetry();
        }
        ui.repaint_after(self.next_refresh - now);

        let c = ui.colors;
        let mut area = ui.bounds();
        let narrow = area.w < NARROW;
        let bar = area.cut_top(TITLE_BAR);
        let navigation = area.cut_left(if narrow { 64.0 } else { NAVIGATION });
        self.navigation(ui, navigation, narrow);
        self.title_bar(ui, bar);

        // The page lies on its own surface, as in Windows Settings.
        let footer = area.cut_bottom(30.0);
        self.footer(ui, footer);
        let surface = rect(area.x, area.y, area.w - 8.0, area.h);
        let fill = if ui.see_through { c.background.fade(0.55) } else { c.background };
        ui.scene.rounded(surface, 10.0, fill, Some((1.0, c.card_border.fade(0.8))));
        ui.scene.push_clip(surface.inset(1.0), 0.0);
        let page = self.current;
        self.page().ui(ui, surface.inset(16.0));
        ui.scene.pop_clip();
        if page != self.current {
            ui.repaint_after(Duration::ZERO);
        }

        let message = self.app.message.borrow().clone();
        if let Some(message) = message
            && let Some(button) = ui.prompt("shell-message", &message)
        {
            self.app.answer(button);
        }
        crate::update::dialog(&self.app, ui);
    }

    fn wake(&mut self) {
        for page in self.pages.iter_mut().flatten() {
            page.wake();
        }
    }

    fn close(&mut self, window: &Window) -> bool {
        if (self.close_exits)() {
            return true;
        }
        for page in self.pages.iter_mut().flatten() {
            page.window_closed();
        }
        window.hide();
        false
    }

    fn visible(&mut self, visible: bool) {
        self.is_visible = visible;
        self.page().visible(visible);
        if visible || !self.app.is_minimized() {
            for page in self.pages.iter_mut().flatten() {
                page.window_visible(visible);
            }
        }
        if visible {
            self.next_refresh = Instant::now();
        }
    }

    fn message(&mut self, _: &Window, message: u32, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
        if let Some(handler) = &mut self.on_message {
            handler(message, wparam, lparam);
        }
        None
    }

    fn presented(&mut self, frame: minimalad_toolkit::Frame) {
        if let Some(sink) = &mut self.on_frame {
            sink(frame);
        }
    }
}

/// Title line of a page: name, one sentence, and room for buttons at the right. Returns that room.
pub fn page_header(ui: &mut Ui<'_>, area: &mut Rect, title: &str, text: &str, buttons: f32) -> Rect {
    let c = ui.colors;
    let mut head = area.cut_top(46.0);
    let room = head.cut_right(buttons);
    let place = head.cut_top(26.0);
    ui.label(place, title, TextStyle::size(20.0).weight(600), c.text);
    ui.label(head, text, BODY, c.text_secondary);
    area.cut_top(12.0);
    room
}
