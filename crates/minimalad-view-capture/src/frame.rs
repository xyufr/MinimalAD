//! Parts that the windows of this crate share.

use minimalad_core::i18n::t;
use minimalad_toolkit::widgets::TITLE;
use minimalad_toolkit::window::TITLE_BAR;
use minimalad_toolkit::{Rect, Ui, rect};

/// The title bar of a separate window. Returns the area below it.
pub fn title_bar(ui: &mut Ui<'_>, title: &str, resizable: bool) -> Rect {
    let mut area = ui.bounds();
    let mut bar = area.cut_top(TITLE_BAR);
    ui.drag_area(bar);
    let names = [t("ShellMinimize"), t("ShellMaximize"), t("ShellClose")];
    let caption = rect(bar.x, bar.y, bar.w, 32.0);
    let used = ui.caption_buttons(caption, names, resizable);
    bar.cut_right(used + 8.0);
    bar.cut_left(16.0);
    ui.logo(bar.cut_left(22.0).centered(22.0, 22.0));
    bar.cut_left(10.0);
    let color = ui.colors.text;
    ui.label(bar, title, TITLE, color);
    area
}
