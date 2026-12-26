//! What lies above the page: menus, tooltips and in-window dialogs.

use std::rc::Rc;
use std::time::{Duration, Instant};

use minimalad_renderer::{Point, Rect, Size, TextStyle, pt, rect};
use windows::Win32::UI::Input::KeyboardAndMouse::{VK_DOWN, VK_ESCAPE, VK_RETURN, VK_SPACE, VK_TAB, VK_UP};

use crate::icons;
use crate::ui::{Event, Id, MouseButton, NodeInfo, Role, Ui};
use crate::widgets::{BODY, ButtonKind, RowButton, SMALL};

const ITEM: f32 = 32.0;
const TOOLTIP_DELAY: Duration = Duration::from_millis(500);

#[derive(Clone, Debug)]
pub struct MenuItem {
    pub text: Rc<str>,
    pub icon: Option<&'static str>,
    pub checked: bool,
    pub enabled: bool,
    pub separator: bool,
}

impl MenuItem {
    pub fn new(text: impl Into<Rc<str>>) -> Self {
        Self { text: text.into(), icon: None, checked: false, enabled: true, separator: false }
    }
    /// A line between groups. It counts as an item, so indices stay simple.
    pub fn separator() -> Self {
        Self { separator: true, enabled: false, ..Self::new("") }
    }
    pub fn icon(mut self, icon: &'static str) -> Self {
        self.icon = Some(icon);
        self
    }
    pub fn checked(mut self, checked: bool) -> Self {
        self.checked = checked;
        self
    }
    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }
}

pub(crate) struct OpenMenu {
    owner: Id,
    /// The menu goes below this area, or above it when there is no room.
    anchor: Rect,
    items: Rc<[MenuItem]>,
    highlighted: Option<usize>,
    /// Matches the width of a combo box.
    width: f32,
    focus_before: Option<Id>,
    just_opened: bool,
}

pub(crate) struct PopupResult {
    owner: Id,
    index: usize,
}

pub(crate) struct Tooltip {
    id: Id,
    area: Rect,
    text: Rc<str>,
    since: Instant,
    at: Point,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PromptKind {
    #[default]
    Info,
    Question,
    Warning,
    Error,
    Success,
}

/// A question or message inside the window. Show it with [`Ui::prompt`] at the end of `View::ui`.
#[derive(Clone, Debug, Default)]
pub struct Prompt {
    pub kind: PromptKind,
    pub title: String,
    pub text: String,
    /// The first button is on the right and is the default. The last one also answers Escape.
    pub buttons: Vec<String>,
    /// The first button deletes something: it is red and Enter does not press it.
    pub destructive: bool,
}

impl Prompt {
    pub fn message(kind: PromptKind, title: impl Into<String>, text: impl Into<String>, ok: &str) -> Self {
        Self { kind, title: title.into(), text: text.into(), buttons: vec![ok.into()], destructive: false }
    }
    pub fn confirm(title: impl Into<String>, text: impl Into<String>, yes: &str, no: &str) -> Self {
        Self {
            kind: PromptKind::Question,
            title: title.into(),
            text: text.into(),
            buttons: vec![yes.into(), no.into()],
            destructive: false,
        }
    }
    pub fn destructive(mut self) -> Self {
        self.destructive = true;
        self.kind = PromptKind::Warning;
        self
    }
}

impl Ui<'_> {
    pub fn is_menu_open(&self, owner: impl Into<Id>) -> bool {
        let owner = owner.into();
        self.context.menu.as_ref().is_some_and(|m| m.owner == owner)
    }

    /// Index chosen in a menu that `owner` opened, once.
    pub fn menu_result(&mut self, owner: impl Into<Id>) -> Option<usize> {
        let owner = owner.into();
        self.context.popup_result.take_if(|r| r.owner == owner).map(|r| r.index)
    }

    pub fn open_menu_below(&mut self, owner: impl Into<Id>, area: Rect, items: Vec<MenuItem>) {
        let highlighted = items.iter().position(|i| i.checked);
        self.context.menu = Some(OpenMenu {
            owner: owner.into(),
            anchor: area,
            items: items.into(),
            highlighted,
            width: area.w,
            focus_before: self.context.focus,
            just_opened: true,
        });
    }

    /// A context menu at the mouse, or at `fallback` when it was opened with the keyboard.
    pub fn open_context_menu(&mut self, owner: impl Into<Id>, fallback: Point, items: Vec<MenuItem>) {
        let at = self.context.mouse.unwrap_or(fallback);
        self.open_menu_below(owner, rect(at.x, at.y, 0.0, 0.0), items);
    }

    /// Dims the page and gives `content` a card in the middle. Everything below is out of reach.
    /// Returns true when the user pressed Escape.
    pub fn modal(&mut self, id: impl Into<Id>, size: Size, content: impl FnOnce(&mut Self, Rect)) -> bool {
        let id = id.into();
        self.context.modal_seen = Some(id);
        let t = self.animate_from(id.with("appear"), 0.0, 1.0, 160);
        let bounds = self.bounds();
        let dim = if self.colors.dark { 0.55 } else { 0.35 };
        self.scene.fill(bounds, minimalad_renderer::Color::BLACK.fade(dim * t));
        let area = bounds
            .centered(size.w.min(bounds.w - 32.0), size.h.min(bounds.h - 32.0))
            .offset(0.0, (1.0 - t) * 10.0)
            .snapped(self.scale);
        self.scene.shadow(area, 12.0, 18.0, minimalad_renderer::Color::BLACK.fade(0.30 * t));
        let (fill, border) = (self.colors.popup, self.colors.popup_border);
        self.scene.rounded(area, 12.0, fill, Some((1.0, border)));
        let before = std::mem::replace(&mut self.layer, 1);
        if self.context.modal != Some(id) {
            // The first frame: whatever had the focus is out of reach now.
            self.context.focus = None;
        }
        content(self, area.inset(24.0));
        let escape = self.take_key(|k| k.plain(VK_ESCAPE));
        self.layer = before;
        escape
    }

    /// Shows the question. Returns the index of the button once the user answered.
    pub fn prompt(&mut self, id: impl Into<Id>, prompt: &Prompt) -> Option<usize> {
        let id = id.into();
        let title_style = TextStyle::size(16.0).weight(600).wrapped();
        let width = self.size.w.min(480.0 + 32.0) - 32.0;
        let text_width = width - 48.0 - 52.0;
        let title_height = self.measure(&prompt.title, &title_style, text_width).h;
        let text_height =
            if prompt.text.is_empty() { 0.0 } else { self.measure(&prompt.text, &BODY.wrapped(), text_width).h };
        let shown = text_height.min((self.size.h - 220.0).max(60.0));
        let height = 48.0 + title_height + 8.0 + shown + 24.0 + 32.0;
        let mut answer = None;
        let escape = self.modal(id, Size { w: width, h: height }, |ui, area| {
            ui.context.nodes.push(crate::ui::Node {
                id: id.with("dialog"),
                role: Role::Dialog,
                name: prompt.title.as_str().into(),
                value: None,
                help: Some(prompt.text.as_str().into()),
                rect: area,
                full: area,
                focusable: false,
                enabled: true,
                checked: None,
                selected: None,
                group: 0,
                layer: 1,
            });
            let mut area = area;
            let mut buttons = area.cut_bottom(32.0);
            let icon = area.cut_left(52.0);
            let c = ui.colors;
            let (glyph, fill, color) = match prompt.kind {
                PromptKind::Info => (icons::INFO, c.info, c.info_text),
                PromptKind::Question => (icons::INFO, c.selected, c.selected_text),
                PromptKind::Warning => (icons::WARNING, c.warn, c.warn_text),
                PromptKind::Error => (icons::ERROR, c.danger.fade(0.15), c.danger_text),
                PromptKind::Success => (icons::COMPLETED, c.ok, c.ok_text),
            };
            let circle = rect(icon.x, icon.y, 36.0, 36.0);
            ui.scene.ellipse(circle, fill, None);
            ui.icon(circle, glyph, 17.0, color);
            let title = area.cut_top(title_height);
            ui.label(title, &prompt.title, title_style, c.text);
            area.cut_top(8.0);
            let view = rect(area.x, area.y, area.w, shown);
            ui.scroll(id.with("text"), view, |ui, place| {
                ui.paragraph(rect(place.x, place.y, text_width, 0.0), &prompt.text, BODY, c.text_secondary)
            });
            for (index, text) in prompt.buttons.iter().enumerate() {
                let w = ui.button_width(text, None).max(88.0);
                let place = buttons.cut_right(w);
                buttons.cut_right(8.0);
                let kind = match (index, prompt.destructive) {
                    (0, true) => ButtonKind::Danger,
                    (0, false) => ButtonKind::Primary,
                    _ => ButtonKind::Secondary,
                };
                if ui.button(id.with(index), place, None, text, kind).clicked {
                    answer = Some(index);
                }
            }
            if ui.context.focus.is_none() {
                let first = if prompt.destructive { prompt.buttons.len().saturating_sub(1) } else { 0 };
                ui.context.focus = Some(id.with(first));
            }
        });
        answer.or(escape.then(|| prompt.buttons.len().saturating_sub(1)))
    }

    /// Buttons at the right end of `area`, the main one last. For custom dialogs.
    pub fn dialog_buttons(&mut self, area: Rect, buttons: &[RowButton<'_>]) -> Option<usize> {
        let mut area = area;
        let mut clicked = None;
        for (index, b) in buttons.iter().enumerate().rev() {
            let place = area.cut_right(self.button_width(b.text, b.icon).max(88.0));
            area.cut_right(8.0);
            if self.enabled(b.enabled, |ui| ui.button(b.id, place, b.icon, b.text, b.kind)).clicked {
                clicked = Some(index);
            }
        }
        clicked
    }

    /// Draws the open menu and lets it react. Called by the window after the view.
    pub(crate) fn show_menu(&mut self) {
        let Some(mut menu) = self.context.menu.take() else {
            return;
        };
        self.layer = 2;
        self.disabled = false;
        let bounds = self.bounds().inset(4.0);
        let has_icons = menu.items.iter().any(|i| i.icon.is_some() || i.checked);
        let left = if has_icons { 34.0 } else { 14.0 };
        let text_width = menu.items.iter().map(|i| self.measure(&i.text, &BODY, 0.0).w).fold(0.0, f32::max);
        let w = (text_width + left + 22.0).max(menu.width).min(bounds.w);
        let item_height = |i: &MenuItem| if i.separator { 9.0 } else { ITEM };
        let content: f32 = menu.items.iter().map(item_height).sum();
        let (below, above) = (bounds.bottom() - menu.anchor.bottom() - 4.0, menu.anchor.y - bounds.y - 4.0);
        let wanted = content + 8.0;
        let down = wanted <= below || below >= above;
        let h = wanted.min(if down { below } else { above }).max(ITEM + 8.0);
        let x = menu.anchor.x.min(bounds.right() - w).max(bounds.x);
        let y = if down { menu.anchor.bottom() + 4.0 } else { menu.anchor.y - 4.0 - h };
        let mut area = rect(x, y, w, h).snapped(self.scale);
        // Rounding down would leave a scroll bar for less than a pixel.
        area.h = area.h.max(h);
        self.context.menu_rect = area;

        let mut close = false;
        let mut chosen = None;
        if !menu.just_opened {
            match self.context.event {
                Event::MouseDown { .. } if !self.context.mouse.is_some_and(|m| area.contains(m)) => close = true,
                Event::Key(key) => {
                    let count = menu.items.len();
                    let step = |from: usize, by: usize| {
                        (1..=count).map(|n| (from + n * by) % count).find(|i| menu.items[*i].enabled)
                    };
                    if key.is(VK_ESCAPE) || key.is(VK_TAB) {
                        close = true;
                    } else if key.is(VK_DOWN) {
                        menu.highlighted = step(menu.highlighted.unwrap_or(count - 1), 1);
                    } else if key.is(VK_UP) {
                        menu.highlighted = step(menu.highlighted.unwrap_or(0), count - 1);
                    } else if key.is(VK_RETURN) || key.is(VK_SPACE) {
                        chosen = menu.highlighted;
                    }
                    if let Some(at) = menu.highlighted {
                        let top: f32 = menu.items[..at].iter().map(item_height).sum();
                        self.scroll_into_view(menu.owner.with("menu"), top, top + ITEM, h - 8.0);
                    }
                    self.take_event();
                }
                _ => {}
            }
        }

        let c = self.colors;
        self.scene.shadow(area, 8.0, 10.0, minimalad_renderer::Color::BLACK.fade(0.18));
        self.scene.rounded(area, 8.0, c.popup, Some((1.0, c.popup_border)));
        let items = menu.items.clone();
        let mut hovered = menu.highlighted;
        let highlighted = menu.highlighted;
        let ignore_clicks = menu.just_opened;
        let id = menu.owner.with("menu");
        self.scroll(id, area.inset_xy(0.0, 4.0), |ui, mut place| {
            let start = place.y;
            place.h = f32::MAX;
            for (index, item) in items.iter().enumerate() {
                let row = rect(place.x + 4.0, place.y, place.w - 8.0, item_height(item));
                place.y += row.h;
                if item.separator {
                    ui.separator(rect(row.x + 6.0, row.y + 4.0, row.w - 12.0, 1.0));
                    continue;
                }
                ui.disabled = !item.enabled;
                let info =
                    NodeInfo { checked: item.checked.then_some(true), ..NodeInfo::new(Role::MenuItem, &*item.text) };
                let response = ui.interact(id.with(index), row, info);
                if response.hovered {
                    hovered = Some(index);
                }
                if response.clicked && !ignore_clicks {
                    chosen = Some(index);
                }
                if highlighted == Some(index) {
                    ui.scene.rounded(row, 5.0, c.hover, None);
                }
                if item.checked {
                    ui.icon(rect(row.x + 6.0, row.y, 18.0, row.h), icons::CHECK, 12.0, c.accent_text);
                } else if let Some(icon) = item.icon {
                    ui.icon(rect(row.x + 6.0, row.y, 18.0, row.h), icon, 14.0, c.text_secondary);
                }
                let color = if item.enabled { c.text } else { c.text_muted.fade(0.6) };
                ui.scene.text(
                    rect(row.x + left - 4.0, row.y, row.w - left + 2.0, row.h),
                    item.text.clone(),
                    BODY,
                    color,
                );
                ui.disabled = false;
            }
            place.y - start
        });
        if matches!(self.context.event, Event::None) && hovered != menu.highlighted && self.context.mouse_moved {
            menu.highlighted = hovered;
            self.context.animating = true;
        }
        if let Some(index) = chosen.filter(|i| menu.items[*i].enabled) {
            self.context.popup_result = Some(PopupResult { owner: menu.owner, index });
            close = true;
        }
        if close {
            self.context.focus = menu.focus_before;
            self.context.menu_rect = Rect::EMPTY;
            self.take_event();
        } else {
            menu.just_opened = false;
            self.context.menu = Some(menu);
        }
    }

    /// Draws the tooltip that was asked for in this frame, after a short rest of the mouse.
    pub(crate) fn show_tooltip(&mut self) {
        let Some((id, area, text)) = self.context.tooltip_wanted.take() else {
            self.context.tooltip = None;
            return;
        };
        let (now, mouse) = (self.context.now, self.context.mouse.unwrap_or_default());
        let tip = match self.context.tooltip.take() {
            Some(tip) if tip.id == id => Tooltip { area, text, ..tip },
            _ => Tooltip { id, area, text, since: now, at: mouse },
        };
        let waited = now.duration_since(tip.since);
        if waited < TOOLTIP_DELAY {
            self.repaint_after(TOOLTIP_DELAY - waited);
            self.context.tooltip = Some(Tooltip { at: mouse, ..tip });
            return;
        }
        self.layer = 2;
        let style = SMALL.wrapped();
        let bounds = self.bounds().inset(4.0);
        let size = self.measure(&tip.text, &style, bounds.w.min(360.0) - 20.0);
        let (w, h) = (size.w + 20.0, size.h + 12.0);
        let x = (tip.at.x - 8.0).min(bounds.right() - w).max(bounds.x);
        let mut y = tip.at.y.max(tip.area.y) + 20.0;
        if y + h > bounds.bottom() {
            y = (tip.at.y - h - 8.0).max(bounds.y);
        }
        let t = self.animate_from(tip.id.with(("tip", tip.since)), 0.0, 1.0, 120);
        let shape = rect(x, y, w, h).snapped(self.scale);
        let c = self.colors;
        self.scene.shadow(shape, 6.0, 6.0, minimalad_renderer::Color::BLACK.fade(0.18 * t));
        self.scene.rounded(shape, 6.0, c.popup.fade(t), Some((1.0, c.popup_border.fade(t))));
        let place = rect(pt(shape.x + 10.0, 0.0).x, shape.y + 6.0, size.w + 1.0, size.h);
        self.scene.text(place, tip.text.clone(), style, c.text.fade(t));
        self.context.tooltip = Some(tip);
    }

    /// Whether the press or release of the right button, or the menu key, asks for a context menu here.
    pub fn wants_context_menu(&mut self, area: Rect, focused: bool) -> bool {
        use windows::Win32::UI::Input::KeyboardAndMouse::{VK_APPS, VK_F10};
        let by_mouse =
            matches!(self.context.event, Event::MouseUp { button: MouseButton::Right }) && self.is_hovered(area);
        by_mouse || (focused && self.take_key(|k| k.is(VK_APPS) || (k.shift && k.is(VK_F10))))
    }
}
