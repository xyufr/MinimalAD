//! The icon in the notification area and its menu.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use minimalad_core::i18n::t;
use minimalad_toolkit::tray::{NativeItem, Tray, TrayEvent, native_menu, shield_icon};
use minimalad_toolkit::{Color, defer};

use crate::app::{App, Change};
use crate::parts::Parts;

const ICON_SIZE: i32 = 32;
const RUNNING: u32 = 0x10B981;
const PAUSED: u32 = 0xF59E0B;

pub struct TrayIcon {
    tray: Tray,
    app: Rc<App>,
    is_green: Cell<bool>,
    /// Live values in the tooltip, when the monitor is shown in the notification area only.
    summary: RefCell<Option<String>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
enum Item {
    Open = 1,
    Performance,
    Screenshot,
    Record,
    Optimize,
    QuickScan,
    RealTime,
    Signatures,
    Exit,
}

impl TrayIcon {
    pub fn new(app: Rc<App>, parts: &Rc<Parts>) -> windows::core::Result<Rc<Self>> {
        let tray = {
            let (app, parts) = (app.clone(), Rc::downgrade(parts));
            Tray::new(shield_icon(ICON_SIZE, Color::rgb(PAUSED))?, &app.tray_tip(), move |event| match event {
                TrayEvent::DoubleClick => app.show_window(),
                TrayEvent::Menu(x, y) => {
                    let (app, parts) = (app.clone(), parts.clone());
                    // The menu has its own message loop, which must not run inside this event.
                    defer(move || {
                        if let Some(parts) = parts.upgrade() {
                            show_menu(&app, &parts, (x, y));
                        }
                    });
                }
                TrayEvent::TaskbarCreated => {
                    if let Some(parts) = parts.upgrade() {
                        parts.taskbar_created();
                    }
                }
                TrayEvent::Activate => {}
            })?
        };
        let icon = Rc::new(Self { tray, app: app.clone(), is_green: Cell::new(false), summary: RefCell::default() });
        let weak = Rc::downgrade(&icon);
        app.listen(move |change| {
            if matches!(change, Change::Telemetry | Change::Language)
                && let Some(icon) = weak.upgrade()
            {
                icon.update();
            }
        });
        Ok(icon)
    }

    fn update(&self) {
        let running = self.app.telemetry.borrow().as_ref().is_some_and(|x| x.real_time_protection_running);
        if self.is_green.replace(running) != running
            && let Ok(icon) = shield_icon(ICON_SIZE, Color::rgb(if running { RUNNING } else { PAUSED }))
        {
            self.tray.set_icon(icon);
        }
        match &*self.summary.borrow() {
            Some(summary) => self.tray.set_tip(&format!("MinimalAD | {summary}")),
            None => self.tray.set_tip(&self.app.tray_tip()),
        }
    }

    pub fn set_summary(&self, summary: Option<String>) {
        *self.summary.borrow_mut() = summary;
        self.update();
    }

    pub fn notify(&self, title: &str, text: &str, warning: bool) {
        self.tray.notify(title, text, warning);
    }

    pub fn hwnd(&self) -> windows::Win32::Foundation::HWND {
        self.tray.hwnd()
    }
}

fn show_menu(app: &Rc<App>, parts: &Rc<Parts>, at: (i32, i32)) {
    let Some(owner) = parts.tray_window() else { return };
    let running = app.telemetry.borrow().as_ref().is_some_and(|x| x.real_time_protection_running);
    // Windows shows what follows the tab at the right edge, where shortcuts belong.
    let with_hotkey = |text: &str, hotkey: Option<String>| match hotkey {
        Some(keys) => format!("{text}\t{keys}"),
        None => text.into(),
    };
    let (shot_keys, record_keys) = parts.hotkey_texts();
    let item = |id: Item, text: &str| NativeItem::new(id as u32, text);
    let items = [
        item(Item::Open, t("TrayOpen")).default_item(),
        item(Item::Performance, t("PerfMenuOpenDetail")),
        item(Item::Screenshot, &with_hotkey(t("TrayScreenshot"), shot_keys)),
        item(
            Item::Record,
            &with_hotkey(t(if parts.is_recording() { "TrayStopRecord" } else { "TrayRecord" }), record_keys),
        ),
        item(Item::Optimize, t("TrayOptimizeDefender")).enabled(!app.defender_busy.get()),
        NativeItem::Separator,
        item(Item::QuickScan, t("TrayQuickScan")),
        item(Item::RealTime, t(if running { "TrayPauseRt" } else { "TrayEnableRt" })),
        item(Item::Signatures, t("TrayUpdateSig")),
        NativeItem::Separator,
        item(Item::Exit, t("TrayExit")),
    ];
    let Some(chosen) = native_menu(owner, at, &items) else { return };
    match chosen {
        x if x == Item::Open as u32 => app.show_window(),
        x if x == Item::Performance as u32 => parts.open_performance(),
        x if x == Item::Screenshot as u32 => parts.screenshot(false),
        x if x == Item::Record as u32 => parts.record(false),
        x if x == Item::Optimize as u32 => {
            app.show_window();
            app.optimize_defender(true);
        }
        x if x == Item::QuickScan as u32 => parts.scan_downloads(),
        x if x == Item::RealTime as u32 => app.toggle_real_time(),
        x if x == Item::Signatures as u32 => {
            app.show_window();
            app.update_signatures();
        }
        _ => parts.ask_to_exit(),
    }
}
