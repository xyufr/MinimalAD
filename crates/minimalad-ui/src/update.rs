//! Connects the update window parts to the shell.

use std::rc::Rc;

use minimalad_toolkit::{Rect, Ui};

use crate::app::App;

/// The button in the title bar that looks for a new version, takes its place at the right end of `bar`.
pub fn title_button(_app: &Rc<App>, _ui: &mut Ui<'_>, _bar: &mut Rect, _compact: bool) {}

pub fn dialog(_app: &Rc<App>, _ui: &mut Ui<'_>) {}
