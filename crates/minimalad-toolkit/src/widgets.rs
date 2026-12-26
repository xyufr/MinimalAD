//! Buttons, check boxes, badges, cards, progress and navigation.

use std::time::Duration;

use minimalad_renderer::{Color, Rect, TextStyle, pt, rect};

use crate::icons;
use crate::overlay::MenuItem;
use crate::theme;
use crate::ui::{Cursor, Id, NodeInfo, Response, Role, Ui};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ButtonKind {
    /// The one main action of a page.
    Primary,
    #[default]
    Secondary,
    /// No surface until the mouse is over it.
    Subtle,
    Danger,
    /// On the gradient card.
    Hero,
    HeroSecondary,
}

pub const CONTROL_HEIGHT: f32 = 32.0;
pub const RADIUS: f32 = 6.0;
pub const CARD_RADIUS: f32 = 12.0;

pub const TITLE: TextStyle = TextStyle::size(14.0).weight(600);
pub const BODY: TextStyle = TextStyle::size(13.0);
pub const SMALL: TextStyle = TextStyle::size(12.0);

impl Ui<'_> {
    /// Surface of a card. Returns its inside.
    pub fn card(&mut self, area: Rect, padding: f32) -> Rect {
        let (shadow, card, border) = (self.colors.shadow, self.colors.card, self.colors.card_border);
        let area = area.snapped(self.scale);
        self.scene.shadow(area, CARD_RADIUS, 5.0, shadow);
        self.scene.rounded(area, CARD_RADIUS, card, Some((1.0, border)));
        area.inset(padding)
    }

    /// A card filled to its edges by something square, such as a table.
    pub fn card_filled(&mut self, area: Rect, content: impl FnOnce(&mut Self, Rect)) {
        let inside = self.card(area, 1.0);
        self.scene.push_clip(inside, CARD_RADIUS - 1.0);
        content(self, inside);
        self.scene.pop_clip();
    }

    fn button_colors(&self, kind: ButtonKind) -> (Color, Color, Option<Color>) {
        let c = &self.colors;
        match kind {
            ButtonKind::Primary => (c.accent, c.on_accent, None),
            ButtonKind::Secondary => (c.button, c.button_text, Some(c.button_border)),
            ButtonKind::Subtle => (Color::TRANSPARENT, c.text, None),
            ButtonKind::Danger => (c.danger, Color::WHITE, None),
            ButtonKind::Hero => (c.hero_button, c.hero_button_text, None),
            ButtonKind::HeroSecondary => (c.hero_button2, c.hero_button2_text, None),
        }
    }

    /// Width a button needs for its text and icon.
    pub fn button_width(&self, text: &str, icon: Option<&str>) -> f32 {
        let label = if text.is_empty() { 0.0 } else { self.measure(text, &BODY.weight(600), 0.0).w };
        match (icon, text.is_empty()) {
            (Some(_), true) => CONTROL_HEIGHT,
            (Some(_), false) => label + 24.0 + 22.0,
            (None, _) => label + 28.0,
        }
    }

    pub fn button(
        &mut self,
        id: impl Into<Id>,
        area: Rect,
        icon: Option<&'static str>,
        text: &str,
        kind: ButtonKind,
    ) -> Response {
        self.button_named(id, area, icon, text, text, kind)
    }

    /// A button that shows only an icon. `name` is its tooltip and what a screen reader says.
    pub fn icon_button(
        &mut self,
        id: impl Into<Id>,
        area: Rect,
        icon: &'static str,
        name: &str,
        kind: ButtonKind,
    ) -> Response {
        let id = id.into();
        let response = self.button_named(id, area, Some(icon), "", name, kind);
        self.tooltip(id, area, name);
        response
    }

    fn button_named(
        &mut self,
        id: impl Into<Id>,
        area: Rect,
        icon: Option<&'static str>,
        text: &str,
        name: &str,
        kind: ButtonKind,
    ) -> Response {
        let id = id.into();
        let area = area.snapped(self.scale);
        let response = self.interact(id, area, NodeInfo::new(Role::Button, name));
        let (fill, color, border) = self.button_colors(kind);
        let fade = if self.disabled { 0.5 } else { 1.0 };
        let radius = RADIUS.min(area.h / 2.0);
        self.scene.rounded(area, radius, fill.fade(fade), border.map(|b| (1.0, b.fade(fade))));
        self.hover_layer(id, area, radius, &response, kind);
        let mut inside = area.inset_xy(if text.is_empty() { 0.0 } else { 12.0 }, 0.0);
        if let Some(icon) = icon {
            if text.is_empty() {
                self.icon(inside, icon, 15.0, color);
            } else {
                let place = inside.cut_left(16.0);
                self.icon(place, icon, 14.0, color);
                inside.cut_left(6.0);
            }
        }
        if !text.is_empty() {
            let style = if icon.is_some() { BODY.weight(600) } else { BODY.weight(600).center() };
            // Without a rounding error at the edge a text that fits would get an ellipsis.
            let place = rect(inside.x - 2.0, inside.y, inside.w + 4.0, inside.h);
            let place = if icon.is_some() { rect(inside.x, inside.y, inside.w + 4.0, inside.h) } else { place };
            let color = color.fade(fade);
            if self.is_hovered(area) && self.measure(text, &style, 0.0).w > place.w {
                self.tooltip(id, area, text);
            }
            self.scene.text(place, text, style, color);
        }
        self.focus_ring(&response, radius);
        response
    }

    pub(crate) fn hover_layer(&mut self, id: Id, area: Rect, radius: f32, response: &Response, kind: ButtonKind) {
        let on_color = matches!(kind, ButtonKind::Primary | ButtonKind::Danger | ButtonKind::Hero);
        let level = if response.held {
            1.0
        } else if response.hovered {
            0.55
        } else {
            0.0
        };
        let level = self.animate(id.with("hover"), level, 120);
        if level > 0.0 {
            let base = if on_color { Color(0x40000000) } else { self.colors.pressed };
            let layer = if on_color || !self.colors.dark { base.fade(level) } else { Color::WHITE.fade(level * 0.10) };
            self.scene.rounded(area, radius, layer, None);
        }
    }

    /// Buttons next to each other, wrapping when there is no room. Returns the clicked index and the height.
    pub fn button_row(&mut self, area: Rect, buttons: &[RowButton<'_>]) -> (Option<usize>, f32) {
        let mut flow = crate::ui::Flow::new(area, 8.0);
        let mut clicked = None;
        for (index, b) in buttons.iter().enumerate() {
            let place = flow.place(self.button_width(b.text, b.icon).min(area.w), CONTROL_HEIGHT);
            let response = self.enabled(b.enabled, |ui| ui.button(b.id, place, b.icon, b.text, b.kind));
            if let Some(hint) = b.hint {
                self.tooltip(Id::from(b.id), place, hint);
                self.describe_last(hint);
            }
            if response.clicked {
                clicked = Some(index);
            }
        }
        (clicked, flow.height())
    }

    /// Text that reacts like a link.
    pub fn link(&mut self, id: impl Into<Id>, area: Rect, text: &str) -> bool {
        let response = self.interact(id.into(), area, NodeInfo::new(Role::Link, text));
        let style = TextStyle { underline: response.hovered, ..BODY };
        if response.hovered {
            self.set_cursor(Cursor::Hand);
        }
        let color = self.colors.accent_text;
        self.scene.text(area, text, style, color);
        self.focus_ring(&response, 4.0);
        response.clicked
    }

    pub fn check_box_width(&self, text: &str) -> f32 {
        28.0 + self.measure(text, &BODY, 0.0).w
    }

    /// Returns true when the user changed it.
    pub fn check_box(&mut self, id: impl Into<Id>, area: Rect, checked: &mut bool, text: &str) -> bool {
        self.check_box_named(id, area, checked, text, text)
    }

    pub fn check_box_named(
        &mut self,
        id: impl Into<Id>,
        area: Rect,
        checked: &mut bool,
        text: &str,
        name: &str,
    ) -> bool {
        let id = id.into();
        let info = NodeInfo::new(Role::CheckBox, name).checked(*checked);
        let response = self.interact(id, area, info);
        if response.clicked {
            *checked = !*checked;
        }
        let on = self.animate(id.with("on"), if *checked { 1.0 } else { 0.0 }, 120);
        let fade = if self.disabled { 0.5 } else { 1.0 };
        let square = rect(area.x, area.y + (area.h - 18.0) / 2.0, 18.0, 18.0).snapped(self.scale);
        let border = if response.hovered {
            self.colors.accent_text
        } else {
            self.colors.input_border.mix(self.colors.text_muted, 0.5)
        };
        self.scene.rounded(square, 4.0, self.colors.input.fade(fade), Some((1.0, border.fade(fade))));
        if on > 0.0 {
            self.scene.rounded(square, 4.0, self.colors.accent.fade(on * fade), None);
            let mark = self.colors.on_accent.fade(on * fade);
            self.scene.path(square.inset(3.0), 24.0, "M5 12.5 10 17.5 19.5 7", None, Some((1.8, mark)));
        }
        if !text.is_empty() {
            let place = rect(area.x + 26.0, area.y, (area.w - 26.0).max(0.0) + 2.0, area.h);
            let color = self.colors.text.fade(fade);
            if self.is_hovered(area) && self.measure(text, &BODY, 0.0).w > place.w {
                self.tooltip(id, area, text);
            }
            self.scene.text(place, text, BODY, color);
        }
        self.focus_ring(&Response { rect: if text.is_empty() { square } else { area }, ..response }, 4.0);
        response.clicked
    }

    /// An on/off switch at the right edge of `area`, with its text on the left.
    pub fn switch(&mut self, id: impl Into<Id>, area: Rect, on: &mut bool, text: &str) -> bool {
        let changed = self.toggle(id, area, on, text);
        let color = self.colors.text;
        self.label(rect(area.x, area.y, area.w - 52.0, area.h), text, BODY, color);
        changed
    }

    /// The switch alone, at the right edge of `area`. All of `area` reacts to clicks.
    pub fn toggle(&mut self, id: impl Into<Id>, area: Rect, on: &mut bool, name: &str) -> bool {
        let id = id.into();
        let response = self.interact(id, area, NodeInfo::new(Role::CheckBox, name).checked(*on));
        if response.clicked {
            *on = !*on;
        }
        let track = { area }.cut_right(40.0).centered(40.0, 20.0).snapped(self.scale);
        let t = self.animate(id.with("on"), if *on { 1.0 } else { 0.0 }, 150);
        let fade = if self.disabled { 0.5 } else { 1.0 };
        let fill = self.colors.input.mix(self.colors.accent, t).fade(fade);
        let border = self.colors.text_muted.mix(self.colors.accent, t).fade(fade);
        self.scene.rounded(track, 10.0, fill, Some((1.0, border)));
        let knob = if response.hovered { 14.0 } else { 12.0 };
        let center = pt(track.x + 10.0 + 20.0 * t, track.y + 10.0);
        let color = self.colors.text_secondary.mix(self.colors.on_accent, t).fade(fade);
        self.scene.ellipse(rect(center.x, center.y, 0.0, 0.0).outset(knob / 2.0), color, None);
        self.focus_ring(&response, 6.0);
        response.clicked
    }

    /// A closed list. Returns the index the user chose.
    pub fn combo(
        &mut self,
        id: impl Into<Id>,
        area: Rect,
        name: &str,
        items: &[&str],
        selected: usize,
    ) -> Option<usize> {
        self.combo_with_icon(id, area, None, name, items, selected)
    }

    pub fn combo_with_icon(
        &mut self,
        id: impl Into<Id>,
        area: Rect,
        icon: Option<&'static str>,
        name: &str,
        items: &[&str],
        selected: usize,
    ) -> Option<usize> {
        use windows::Win32::UI::Input::KeyboardAndMouse::{VK_DOWN, VK_UP};
        let id = id.into();
        let area = area.snapped(self.scale);
        let shown = items.get(selected).copied().unwrap_or("");
        let info = NodeInfo::new(Role::ComboBox, name).value(shown.to_owned());
        let response = self.interact(id, area, info);
        let mut chosen = self.menu_result(id);
        if response.focused {
            if selected + 1 < items.len() && self.take_key(|k| k.plain(VK_DOWN)) {
                chosen = Some(selected + 1);
            } else if selected > 0 && self.take_key(|k| k.plain(VK_UP)) {
                chosen = Some(selected - 1);
            }
        }
        if response.clicked {
            let items = items.iter().enumerate().map(|(i, text)| MenuItem::new(*text).checked(i == selected)).collect();
            self.open_menu_below(id, area, items);
        }
        let fade = if self.disabled { 0.5 } else { 1.0 };
        let border =
            if response.hovered || self.is_menu_open(id) { self.colors.accent_text } else { self.colors.input_border };
        self.scene.rounded(area, RADIUS, self.colors.input.fade(fade), Some((1.0, border.fade(fade))));
        let mut inside = area.inset_xy(10.0, 0.0);
        let arrow = inside.cut_right(12.0);
        self.icon(arrow, icons::CHEVRON_DOWN, 10.0, self.colors.text_secondary);
        inside.cut_right(6.0);
        if let Some(icon) = icon {
            let place = inside.cut_left(16.0);
            self.icon(place, icon, 14.0, self.colors.text_secondary);
            inside.cut_left(6.0);
        }
        let color = self.colors.text.fade(fade);
        // In a tight place the icon stands alone. Half a letter would say less than none.
        if icon.is_none() || inside.w >= 24.0 {
            self.scene.text(rect(inside.x, inside.y, inside.w + 3.0, inside.h), shown, BODY, color);
        }
        if icon.is_some() {
            self.tooltip(id, area, name);
        }
        self.focus_ring(&response, RADIUS);
        chosen.filter(|index| *index != selected && *index < items.len())
    }

    /// Width a combo needs for its longest item.
    pub fn combo_width(&self, items: &[&str], icon: bool) -> f32 {
        let text = items.iter().map(|i| self.measure(i, &BODY, 0.0).w).fold(0.0, f32::max);
        text + 40.0 + if icon { 22.0 } else { 0.0 }
    }

    /// A few choices next to each other, all visible.
    pub fn segmented(
        &mut self,
        id: impl Into<Id>,
        area: Rect,
        name: &str,
        items: &[&str],
        selected: usize,
    ) -> Option<usize> {
        let id = id.into();
        let area = area.snapped(self.scale);
        self.scene.rounded(area, 8.0, self.colors.track.fade(0.7), None);
        let mut chosen = None;
        let inside = area.inset(3.0);
        let position = self.animate(id.with("position"), selected as f32, 160);
        let w = inside.w / items.len().max(1) as f32;
        let mark = rect(inside.x + w * position, inside.y, w, inside.h);
        self.scene.rounded(mark, 6.0, self.colors.card, Some((1.0, self.colors.card_border)));
        for (index, (place, text)) in inside.columns(items.len(), 0.0).zip(items).enumerate() {
            let info =
                NodeInfo::new(Role::RadioButton, format!("{name}: {text}")).selected(index == selected).group(id.0);
            let response = self.interact(id.with(index), place, info);
            if response.clicked && index != selected {
                chosen = Some(index);
            }
            let color = if index == selected { self.colors.accent_text } else { self.colors.text_secondary };
            let style = if index == selected { SMALL.weight(600).center() } else { SMALL.center() };
            self.scene.text(place, *text, style, color);
            self.focus_ring(&response, 6.0);
        }
        chosen
    }

    /// Small rounded label. Returns its width.
    pub fn badge(&mut self, at: Rect, text: &str, fill: Color, color: Color) -> f32 {
        let style = TextStyle::size(11.5).weight(600);
        let w = (self.measure(text, &style, 0.0).w + 18.0).min(at.w);
        let shape = rect(at.x, at.y, w, at.h);
        self.scene.rounded(shape, at.h / 2.0, fill, None);
        self.label(shape.inset_xy(8.0, 0.0), text, TextStyle { size: 11.5, ..style }.center(), color);
        w
    }

    /// A filled message strip. Returns its height.
    pub fn notice(&mut self, area: Rect, icon: &'static str, text: &str, fill: Color, color: Color) -> f32 {
        let text_width = area.w - 48.0;
        let height = self.measure(text, &BODY.wrapped(), text_width).h.max(18.0) + 20.0;
        let shape = rect(area.x, area.y, area.w, height);
        self.scene.rounded(shape, 8.0, fill, None);
        self.icon(rect(area.x + 10.0, area.y + 10.0, 20.0, 18.0), icon, 15.0, color);
        self.paragraph(rect(area.x + 38.0, area.y + 10.0, text_width, height), text, BODY, color);
        height
    }

    /// `share` from 0 to 1, or `None` while the end is unknown.
    pub fn progress(&mut self, id: impl Into<Id>, area: Rect, share: Option<f32>) {
        let track = area.snapped(self.scale);
        let radius = track.h / 2.0;
        self.scene.rounded(track, radius, self.colors.track, None);
        let fill = self.colors.accent;
        match share {
            Some(share) => {
                let share = self.animate(id, share.clamp(0.0, 1.0), 180);
                if share > 0.0 {
                    self.scene.rounded(
                        rect(track.x, track.y, (track.w * share).max(track.h), track.h),
                        radius,
                        fill,
                        None,
                    );
                }
            }
            None => {
                let t = self.cycle(1.6);
                let w = track.w * 0.3;
                self.scene.push_clip(track, 0.0);
                self.scene.rounded(rect(track.x - w + (track.w + w) * t, track.y, w, track.h), radius, fill, None);
                self.scene.pop_clip();
            }
        }
    }

    /// 0 to 1 over and over, about 30 times a second. Stands still when animations are turned off.
    fn cycle(&mut self, seconds: f32) -> f32 {
        if !theme::animations_enabled() {
            return 0.35;
        }
        self.repaint_after(Duration::from_millis(16));
        thread_local!(static BEGUN: std::time::Instant = std::time::Instant::now());
        let t = self.now().saturating_duration_since(BEGUN.with(|b| *b)).as_secs_f32() / seconds;
        t.fract()
    }

    pub fn spinner(&mut self, area: Rect) {
        let size = area.w.min(area.h);
        let width = (size / 11.0).max(2.0);
        let radius = (size - width) / 2.0;
        self.scene.arc(area.center(), radius, 0.0, 1.0, width, self.colors.track);
        let t = self.cycle(0.9);
        self.scene.arc(area.center(), radius, t, 0.27, width, self.colors.accent_text);
    }

    /// Spinner with a text in the middle of an empty area.
    pub fn loading(&mut self, area: Rect, text: &str) {
        let h = 34.0 + 12.0 + self.measure(text, &BODY.wrapped(), 360.0).h;
        let mut place = area.centered(area.w.min(360.0), h);
        let spinner = place.cut_top(34.0).centered(34.0, 34.0);
        self.spinner(spinner);
        place.cut_top(12.0);
        let color = self.colors.text_secondary;
        self.label(place, text, BODY.wrapped().center(), color);
    }

    /// Icon and text where a list has nothing to show.
    pub fn empty_state(&mut self, area: Rect, icon: &'static str, text: &str) {
        let width = area.w.min(420.0) - 16.0;
        let h = self.measure(text, &BODY.wrapped(), width).h;
        let mut place = area.centered(width, 40.0 + 10.0 + h);
        let circle = place.cut_top(40.0).centered(40.0, 40.0);
        self.scene.ellipse(circle, self.colors.neutral, None);
        self.icon(circle, icon, 17.0, self.colors.neutral_text);
        place.cut_top(10.0);
        let color = self.colors.text_secondary;
        self.label(place, text, BODY.wrapped().center(), color);
    }

    /// An entry of the navigation list on the left.
    pub fn nav_item(&mut self, id: impl Into<Id>, area: Rect, icon: &'static str, text: &str, selected: bool) -> bool {
        let id = id.into();
        let area = area.snapped(self.scale);
        let info = NodeInfo::new(Role::Tab, text).selected(selected).group("navigation");
        let response = self.interact(id, area, info);
        let on = self.animate(id.with("selected"), if selected { 1.0 } else { 0.0 }, 160);
        if on > 0.0 {
            self.scene.rounded(area, 8.0, self.colors.selected.fade(on), None);
        }
        if !selected {
            self.hover_layer(id, area, 8.0, &response, ButtonKind::Subtle);
        }
        if on > 0.0 {
            let h = 16.0 * on;
            let bar = rect(area.x, area.y + (area.h - h) / 2.0, 3.0, h);
            self.scene.rounded(bar, 1.5, self.colors.accent_text, None);
        }
        let color = self.colors.text_secondary.mix(self.colors.selected_text, on);
        self.icon(rect(area.x + 12.0, area.y, 20.0, area.h), icon, 16.0, color);
        let color = self.colors.text.mix(self.colors.selected_text, on);
        let style = if selected { BODY.weight(600) } else { BODY };
        self.label(rect(area.x + 42.0, area.y, area.w - 50.0, area.h), text, style, color);
        self.focus_ring(&response, 8.0);
        response.clicked
    }

    /// Shield and check mark.
    pub fn logo(&mut self, area: Rect) {
        let accent = self.colors.accent;
        let stops = [(0.0, accent.mix(Color::WHITE, 0.12)), (0.5, accent), (1.0, accent.mix(Color::BLACK, 0.12))];
        let fill = minimalad_renderer::Fill::Gradient { from: (0.0, 0.0), to: (1.0, 1.0), stops };
        self.scene.rounded(area, area.w * 0.26, fill, None);
        let inner = area.inset(area.w * 0.18);
        let color = self.colors.on_accent;
        self.scene.path(inner, 24.0, icons::LOGO_SHIELD, None, Some((area.w * 0.05, color)));
        self.scene.path(inner, 24.0, icons::LOGO_CHECK, None, Some((area.w * 0.06, color)));
    }

    pub fn separator(&mut self, area: Rect) {
        let y = (area.y * self.scale).round() / self.scale;
        self.scene.fill(rect(area.x, y, area.w, 1.0 / self.scale.max(1.0)), self.colors.grid_line);
    }
}

/// For [`Ui::button_row`].
pub struct RowButton<'a> {
    pub id: &'a str,
    pub icon: Option<&'static str>,
    pub text: &'a str,
    pub kind: ButtonKind,
    pub enabled: bool,
    pub hint: Option<&'a str>,
}

impl<'a> RowButton<'a> {
    pub fn new(id: &'a str, text: &'a str) -> Self {
        Self { id, icon: None, text, kind: ButtonKind::Secondary, enabled: true, hint: None }
    }
    pub fn primary(mut self) -> Self {
        self.kind = ButtonKind::Primary;
        self
    }
    pub fn kind(mut self, kind: ButtonKind) -> Self {
        self.kind = kind;
        self
    }
    pub fn icon(mut self, icon: &'static str) -> Self {
        self.icon = Some(icon);
        self
    }
    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }
    pub fn hint(mut self, hint: &'a str) -> Self {
        self.hint = Some(hint);
        self
    }
}
