//! The features around the main window, and how they start each other.

use std::cell::RefCell;
use std::rc::Rc;

use minimalad_toolkit::tray::NativeItem;
use minimalad_toolkit::window::Page;
use windows::Win32::Foundation::HWND;

use crate::about::AboutPage;
use crate::app::App;
use crate::overview::{Overview, OverviewActions};
use crate::settings::{SettingsActions, SettingsPage};
use crate::shell::PageId;
use crate::tray::TrayIcon;

pub struct Parts {
    app: Rc<App>,
    tray: RefCell<Option<Rc<TrayIcon>>>,
}

impl Parts {
    pub fn new(app: Rc<App>) -> Rc<Self> {
        Rc::new(Self { app, tray: RefCell::default() })
    }

    pub fn set_tray(&self, tray: Rc<TrayIcon>) {
        *self.tray.borrow_mut() = Some(tray);
    }

    pub fn tray_window(&self) -> Option<HWND> {
        self.tray.borrow().as_ref().map(|t| t.hwnd())
    }

    pub fn notify(&self, title: &str, text: &str, warning: bool) {
        if let Some(tray) = &*self.tray.borrow() {
            tray.notify(title, text, warning);
        }
    }

    pub fn make_page(self: &Rc<Self>, page: PageId) -> Box<dyn Page> {
        let app = self.app.clone();
        let call = |f: fn(&Parts)| -> Rc<dyn Fn()> {
            let parts = self.clone();
            Rc::new(move || f(&parts))
        };
        match page {
            PageId::Overview => Box::new(Overview::new(
                app,
                OverviewActions { scan_downloads: call(Self::scan_downloads), open_performance: call(Self::open_performance) },
            )),
            PageId::Settings => {
                let parts = self.clone();
                Box::new(SettingsPage::new(
                    app,
                    SettingsActions {
                        overlay_shown: Rc::new(move || parts.overlay_shown()),
                        toggle_overlay: call(Self::toggle_overlay),
                        check_updates_now: call(Self::check_updates),
                    },
                ))
            }
            _ => Box::new(AboutPage::new(app)),
        }
    }

    pub fn hotkey_texts(&self) -> (Option<String>, Option<String>) {
        (None, None)
    }
    pub fn is_recording(&self) -> bool {
        false
    }
    pub fn taskbar_created(&self) {}
    pub fn open_performance(&self) {}
    pub fn screenshot(&self, _from_window: bool) {}
    pub fn record(&self, _from_window: bool) {}
    pub fn scan_downloads(&self) {}
    pub fn overlay_shown(&self) -> bool {
        false
    }
    pub fn toggle_overlay(&self) {}
    pub fn check_updates(&self) {}

    pub fn exit(&self) {
        minimalad_toolkit::window::quit(0);
    }
}

#[allow(dead_code)]
type Menu = Vec<NativeItem>;
