//! The page "Screenshot" of the main window.

use std::rc::Rc;

use minimalad_core::i18n::t;
use minimalad_toolkit::ui::{Cursor, NodeInfo};
use minimalad_toolkit::widgets::{BODY, CARD_RADIUS, SMALL, TITLE};
use minimalad_toolkit::{Id, Page, Rect, Role, TextStyle, Ui, rect};

use crate::settings::Editor;
use crate::symbols::{self, Symbol};
use crate::{CaptureKind, CaptureUi};

/// What the page needs from the application.
pub struct ScreenshotPageHost {
    /// Takes a screenshot. The application hides its window, calls [`CaptureUi::start`] with a delay of about 250 ms,
    /// and shows the window again when that is done. Runs outside of any view.
    pub capture: Rc<dyn Fn(CaptureKind)>,
}

pub struct ScreenshotPage {
    host: ScreenshotPageHost,
    capture: Rc<CaptureUi>,
    editor: Editor,
}

const ACTIONS: [(CaptureKind, Symbol, &str, &str); 4] = [
    (CaptureKind::Area, symbols::AREA, "CapArea", "CapAreaHint"),
    (CaptureKind::FullScreen, symbols::SCREEN, "CapFullScreen", "CapFullScreenHint"),
    (CaptureKind::Window, symbols::WINDOW, "CapWindow", "CapWindowHint"),
    (CaptureKind::Scrolling, symbols::SCROLL, "ShotScroll", "CapScrollingHint"),
];

impl ScreenshotPage {
    pub(crate) fn new(capture: Rc<CaptureUi>, editor: Editor, host: ScreenshotPageHost) -> Self {
        Self { host, capture, editor }
    }

    /// Four big buttons. Returns their height.
    fn actions(&mut self, ui: &mut Ui<'_>, area: Rect) -> f32 {
        let c = ui.colors;
        let count = if area.w >= 860.0 { 4 } else { 2 };
        let gap = 12.0;
        let width = (area.w - gap * (count - 1) as f32) / count as f32;
        let hint_style = SMALL.wrapped();
        let title_style = TITLE.wrapped();
        let height = |ui: &Ui<'_>, name: &str, hint: &str| {
            let title = ui.measure(name, &title_style, width - 32.0).h;
            16.0 + 40.0 + 12.0 + title + 4.0 + ui.measure(hint, &hint_style, width - 32.0).h + 16.0
        };
        let tallest = ACTIONS.iter().map(|a| height(ui, t(a.2), t(a.3))).fold(0.0, f32::max).ceil();
        let is_free = !self.capture.is_active();
        for (index, (kind, symbol, name, hint)) in ACTIONS.into_iter().enumerate() {
            let (x, y) = ((index % count) as f32, (index / count) as f32);
            let tile = rect(area.x + x * (width + gap), area.y + y * (tallest + gap), width, tallest).snapped(ui.scale);
            let id = Id::new("capture").with(index);
            let info = NodeInfo::new(Role::Button, format!("{}. {}", t(name), t(hint))).group("capture");
            let response = ui.enabled(is_free, |ui| ui.interact(id, tile, info));
            let border = if response.hovered { c.accent_text } else { c.card_border };
            ui.scene.shadow(tile, CARD_RADIUS, 4.0, c.shadow);
            ui.scene.rounded(tile, CARD_RADIUS, c.card, Some((1.0, border)));
            if response.hovered {
                ui.set_cursor(Cursor::Hand);
                ui.scene.rounded(tile, CARD_RADIUS, if response.held { c.pressed } else { c.hover }, None);
            }
            ui.focus_ring(&response, CARD_RADIUS);
            let mut inside = tile.inset(16.0);
            let badge = inside.cut_top(40.0).cut_left(40.0);
            // The usual way to take one stands out.
            let (fill, color) = if index == 0 { (c.accent, c.on_accent) } else { (c.selected, c.selected_text) };
            ui.scene.rounded(badge, 10.0, fill, None);
            symbol.draw(ui.scene, badge.centered(24.0, 24.0), color);
            inside.cut_top(12.0);
            let title = ui.measure(t(name), &title_style, inside.w).h;
            ui.paragraph(inside.cut_top(title + 0.5), t(name), title_style, c.text);
            inside.cut_top(3.5);
            ui.paragraph(inside, t(hint), hint_style, c.text_muted);
            if response.clicked {
                let capture = self.host.capture.clone();
                minimalad_toolkit::defer(move || capture(kind));
            }
        }
        let rows = ACTIONS.len().div_ceil(count) as f32;
        rows * tallest + (rows - 1.0) * gap
    }
}

impl Page for ScreenshotPage {
    fn ui(&mut self, ui: &mut Ui<'_>, area: Rect) {
        let c = ui.colors;
        let mut area = area;
        let mut head = area.cut_top(46.0);
        ui.label(head.cut_top(26.0), t("BtnScreenshot"), TextStyle::size(20.0).weight(600), c.text);
        ui.label(head, t("CapPageSubtitle"), BODY, c.text_secondary);
        area.cut_top(12.0);
        ui.scroll("screenshot", area, |ui, place| {
            // Room for the shadows of the cards.
            let place = place.inset_xy(2.0, 0.0);
            let mut y = place.y + 2.0;
            y += self.actions(ui, rect(place.x, y, place.w, 0.0)) + 16.0;
            y += self.editor.ui(ui, rect(place.x, y, place.w, 0.0));
            y - place.y + 6.0
        });
    }

    fn visible(&mut self, visible: bool) {
        if visible {
            self.editor.reload();
        }
    }
}
