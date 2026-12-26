//! Connects the update feature to the main window.

use std::rc::Rc;
use std::sync::Arc;

use minimalad_core::tf;
use minimalad_toolkit::{Rect, Ui};
use minimalad_update::{AutoCheck, CHECK_INTERVAL, FIRST_CHECK_DELAY, Updater};
use minimalad_view_setup::{UpdateHost, UpdateTarget, Updates};

use crate::app::{App, after};
use crate::parts::Parts;

pub fn start(app: &Rc<App>, parts: &Rc<Parts>, target: UpdateTarget) {
    let weak = || (Rc::downgrade(app), Rc::downgrade(parts));
    let host = UpdateHost {
        new_version: {
            let (_, parts) = weak();
            Rc::new(move |version| {
                if let Some(parts) = parts.upgrade() {
                    parts.notify("MinimalAD", &tf!("UpdateBalloonFmt", version.to_string()), false);
                }
            })
        },
        is_busy: {
            let (_, parts) = weak();
            Rc::new(move || parts.upgrade().is_some_and(|p| p.is_busy()))
        },
        exit: {
            let (_, parts) = weak();
            Rc::new(move || {
                if let Some(parts) = parts.upgrade() {
                    parts.exit();
                }
            })
        },
        restart: {
            let (app, parts) = weak();
            Rc::new(move || {
                if let (Some(app), Some(parts)) = (app.upgrade(), parts.upgrade()) {
                    app.restart.set(true);
                    parts.exit();
                }
            })
        },
    };
    let updates = Updates::new(Arc::new(Updater::new()), target, host);
    *app.updates.borrow_mut() = Some(updates.clone());
    schedule(updates, FIRST_CHECK_DELAY);
}

/// Looks for a new version shortly after the start, then once a day.
fn schedule(updates: Updates, delay: std::time::Duration) {
    after(delay, move || {
        updates.check_in_background(AutoCheck::default_location().load());
        schedule(updates, CHECK_INTERVAL);
    });
}

/// The button in the title bar takes its place at the right end of `bar`.
pub fn title_button(app: &App, ui: &mut Ui<'_>, bar: &mut Rect, compact: bool) {
    let updates = app.updates.borrow().clone();
    if let Some(updates) = updates {
        updates.title_button(ui, bar, compact);
        bar.cut_right(8.0);
    }
}

pub fn dialog(app: &App, ui: &mut Ui<'_>) {
    let updates = app.updates.borrow().clone();
    if let Some(updates) = updates {
        updates.dialog(ui);
    }
}
