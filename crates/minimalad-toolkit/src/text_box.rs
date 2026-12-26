//! A single-line text box with selection, clipboard, undo and input methods.

use minimalad_renderer::{Rect, rect};
use std::time::Duration;
use windows::Win32::UI::Input::KeyboardAndMouse::*;

use crate::dialogs::{clipboard_text, set_clipboard_text};
use crate::icons;
use crate::ui::{Cursor, Event, Id, Key, NodeInfo, Role, Ui};
use crate::widgets::{BODY, RADIUS};

#[derive(Clone, Debug, Default)]
pub(crate) struct EditState {
    caret: usize,
    anchor: usize,
    scroll: f32,
    undo: Vec<(String, usize)>,
    redo: Vec<(String, usize)>,
    /// Consecutive letters are undone together.
    typing: bool,
    blink: Option<std::time::Instant>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct TextOptions<'a> {
    pub placeholder: &'a str,
    pub icon: Option<&'static str>,
    pub read_only: bool,
    /// Characters that may be typed; `None` allows all.
    pub allowed: Option<fn(char) -> bool>,
    /// The border shows that the text is not valid.
    pub invalid: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TextResponse {
    pub changed: bool,
    /// Enter was pressed.
    pub submitted: bool,
    pub focused: bool,
    /// The box had the focus and lost it.
    pub left: bool,
}

const BLINK: Duration = Duration::from_millis(530);

impl EditState {
    fn selection(&self) -> std::ops::Range<usize> {
        self.caret.min(self.anchor)..self.caret.max(self.anchor)
    }

    /// The text may have been replaced by the view since the last frame.
    fn fit(&mut self, text: &str) {
        for at in [&mut self.caret, &mut self.anchor] {
            *at = (*at).min(text.len());
            while !text.is_char_boundary(*at) {
                *at -= 1;
            }
        }
    }

    fn save(&mut self, text: &str, typing: bool) {
        if !(typing && self.typing) {
            self.undo.push((text.to_owned(), self.caret));
            if self.undo.len() > 100 {
                self.undo.remove(0);
            }
        }
        self.redo.clear();
        self.typing = typing;
    }

    fn replace(&mut self, text: &mut String, with: &str, typing: bool) {
        self.save(text, typing && self.selection().is_empty());
        let range = self.selection();
        text.replace_range(range.clone(), with);
        self.caret = range.start + with.len();
        self.anchor = self.caret;
    }

    fn step(&mut self, text: &mut String, back: bool) -> bool {
        let (from, to) = if back { (&mut self.undo, &mut self.redo) } else { (&mut self.redo, &mut self.undo) };
        let Some((earlier, caret)) = from.pop() else {
            return false;
        };
        to.push((std::mem::replace(text, earlier), self.caret));
        self.caret = caret;
        self.anchor = caret;
        self.typing = false;
        self.fit(text);
        true
    }

    fn go(&mut self, to: usize, select: bool) {
        self.caret = to;
        if !select {
            self.anchor = to;
        }
        self.typing = false;
    }

    /// Returns whether the key was used and whether the text changed.
    fn key(&mut self, key: Key, text: &mut String, read_only: bool) -> (bool, bool) {
        let selection = self.selection();
        let code = VIRTUAL_KEY(key.code);
        if key.alt {
            return (false, false);
        }
        match code {
            VK_LEFT if !key.shift && !key.ctrl && !selection.is_empty() => self.go(selection.start, false),
            VK_RIGHT if !key.shift && !key.ctrl && !selection.is_empty() => self.go(selection.end, false),
            VK_LEFT if key.ctrl => self.go(word_before(text, self.caret), key.shift),
            VK_RIGHT if key.ctrl => self.go(word_after(text, self.caret), key.shift),
            VK_LEFT => self.go(before(text, self.caret), key.shift),
            VK_RIGHT => self.go(after(text, self.caret), key.shift),
            VK_HOME => self.go(0, key.shift),
            VK_END => self.go(text.len(), key.shift),
            _ if key.ctrl('A') => {
                self.anchor = 0;
                self.caret = text.len();
            }
            _ if key.ctrl('C') || (key.ctrl && code == VK_INSERT) => {
                if !selection.is_empty() {
                    set_clipboard_text(&text[selection]);
                }
            }
            _ if read_only => return (false, false),
            VK_BACK | VK_DELETE => {
                if selection.is_empty() {
                    self.anchor = match (code == VK_BACK, key.ctrl) {
                        (true, false) => before(text, self.caret),
                        (true, true) => word_before(text, self.caret),
                        (false, false) => after(text, self.caret),
                        (false, true) => word_after(text, self.caret),
                    };
                }
                if self.selection().is_empty() {
                    return (true, false);
                }
                self.replace(text, "", false);
                return (true, true);
            }
            _ if key.ctrl('X') => {
                if selection.is_empty() {
                    return (true, false);
                }
                set_clipboard_text(&text[selection]);
                self.replace(text, "", false);
                return (true, true);
            }
            _ if key.ctrl('V') || (key.shift && code == VK_INSERT) => {
                let Some(pasted) = clipboard_text() else {
                    return (true, false);
                };
                let line: String = pasted.lines().next().unwrap_or("").chars().filter(|c| !c.is_control()).collect();
                self.replace(text, &line, false);
                return (true, true);
            }
            _ if key.ctrl('Z') => return (true, self.step(text, true)),
            _ if key.ctrl('Y') => return (true, self.step(text, false)),
            _ => return (false, false),
        }
        (true, false)
    }
}

/// Byte index of the character before `at`.
pub fn before(text: &str, at: usize) -> usize {
    text[..at].char_indices().next_back().map_or(0, |(i, _)| i)
}

/// Byte index behind the character at `at`.
pub fn after(text: &str, at: usize) -> usize {
    text[at..].chars().next().map_or(at, |c| at + c.len_utf8())
}

/// Where Ctrl+Left goes.
pub fn word_before(text: &str, at: usize) -> usize {
    let head = text[..at].trim_end();
    head.char_indices()
        .rev()
        .find(|(_, c)| !c.is_alphanumeric())
        .map_or(0, |(i, c)| if i + c.len_utf8() == head.len() { i } else { i + c.len_utf8() })
}

/// Where Ctrl+Right goes.
pub fn word_after(text: &str, at: usize) -> usize {
    let tail = &text[at..];
    let word = tail.find(|c: char| !c.is_alphanumeric()).unwrap_or(tail.len());
    let word = if word == 0 { tail.chars().next().map_or(0, char::len_utf8) } else { word };
    let spaces = tail[word..].len() - tail[word..].trim_start().len();
    at + word + spaces
}

impl Ui<'_> {
    pub fn text_box(&mut self, id: impl Into<Id>, area: Rect, name: &str, text: &mut String) -> TextResponse {
        self.text_box_with(id, area, name, text, TextOptions::default())
    }

    pub fn text_box_with(
        &mut self,
        id: impl Into<Id>,
        area: Rect,
        name: &str,
        text: &mut String,
        options: TextOptions<'_>,
    ) -> TextResponse {
        let id = id.into();
        let area = area.snapped(self.scale);
        let info = NodeInfo { keyboard_click: false, ..NodeInfo::new(Role::Edit, name).value(text.clone()) };
        let response = self.interact(id, area, info);
        let mut state = self.context.edits.remove(&id).unwrap_or_default();
        state.fit(text);
        let mut out = TextResponse { focused: response.focused, ..Default::default() };

        let mut inside = area.inset_xy(10.0, 0.0);
        let icon = options.icon.map(|icon| (inside.cut_left(22.0), icon));
        let index = |ui: &Self, state: &EditState, text: &str| {
            let x = ui.mouse().unwrap_or_default().x - inside.x + state.scroll;
            ui.context.text.index_at(text, &BODY, x)
        };

        if response.double_clicked {
            let at = index(self, &state, text);
            state.anchor = word_before(text, after(text, at));
            let end = text[at..].find(|c: char| !c.is_alphanumeric()).map_or(text.len(), |n| at + n);
            state.caret = end.max(state.anchor);
        } else if response.pressed {
            let at = index(self, &state, text);
            state.go(at, shift_is_down());
        } else if response.held && matches!(self.context.event, Event::None) && self.context.mouse_moved {
            let (from, to) = (self.press_origin(), self.mouse().unwrap_or_default());
            if (from.x - to.x).abs() > 2.0 {
                state.caret = index(self, &state, text);
            }
        }

        let caret_before = (state.caret, state.anchor);
        let event = if self.is_reachable() { self.context.event.clone() } else { Event::None };
        match event {
            Event::Key(key) if response.focused => {
                if key.plain(VK_RETURN) {
                    out.submitted = true;
                    self.take_event();
                } else {
                    let (used, changed) = state.key(key, text, options.read_only);
                    out.changed = changed;
                    if used {
                        self.take_event();
                    }
                }
            }
            Event::Char(c) if response.focused && !options.read_only => {
                if !c.is_control() && options.allowed.is_none_or(|allowed| allowed(c)) {
                    state.replace(text, c.encode_utf8(&mut [0; 4]), true);
                    out.changed = true;
                }
                self.take_event();
            }
            Event::SetValue(target, value) if target == id && !options.read_only => {
                state.anchor = 0;
                state.caret = text.len();
                state.replace(text, &value, false);
                out.changed = true;
                self.take_event();
            }
            _ => {}
        }

        if response.hovered {
            self.set_cursor(Cursor::Text);
        }
        self.context.tracked.push(area);

        // Drawing.
        let c = self.colors;
        let fade = if self.is_disabled() { 0.5 } else { 1.0 };
        let border = match () {
            _ if options.invalid => c.danger_text,
            _ if response.focused => c.accent_text,
            _ if response.hovered => c.text_muted,
            _ => c.input_border,
        };
        let line = if response.focused { 1.5 } else { 1.0 };
        self.scene.rounded(area, RADIUS, c.input.fade(fade), Some((line, border.fade(fade))));
        if let Some((place, icon)) = icon {
            self.icon(rect(place.x - 2.0, place.y, 18.0, place.h), icon, 13.0, c.text_muted);
        }

        let engine = self.context.text.clone();
        let caret_x = engine.caret_x(text, &BODY, state.caret);
        let width = engine.measure(text, &BODY, 0.0).w;
        if response.focused {
            if caret_x - state.scroll > inside.w - 2.0 {
                state.scroll = caret_x - inside.w + 2.0;
            } else if caret_x < state.scroll {
                state.scroll = caret_x;
            }
        } else {
            state.scroll = 0.0;
        }
        state.scroll = state.scroll.clamp(0.0, (width - inside.w + 2.0).max(0.0));

        self.scene.push_clip(inside.inset_xy(-1.0, 1.0), 0.0);
        let origin = inside.x - state.scroll;
        let selection = state.selection();
        if response.focused && !selection.is_empty() {
            let (a, b) = (engine.caret_x(text, &BODY, selection.start), engine.caret_x(text, &BODY, selection.end));
            let middle = inside.y + inside.h / 2.0;
            self.scene.fill(rect(origin + a, middle - 10.0, b - a, 20.0), c.accent.fade(0.35));
        }
        if text.is_empty() {
            self.scene.text(inside, options.placeholder, BODY, c.text_muted.fade(fade));
        } else {
            let shown = if response.focused { width.max(inside.w) + 2.0 } else { inside.w + 2.0 };
            self.scene.text(rect(origin, inside.y, shown, inside.h), text.as_str(), BODY, c.text.fade(fade));
        }
        if response.focused {
            let caret = rect((origin + caret_x).round(), inside.y + inside.h / 2.0 - 9.0, 1.0, 18.0);
            self.context.caret = Some(caret);
            let now = self.now();
            if caret_before != (state.caret, state.anchor) || out.changed || state.blink.is_none() || response.pressed {
                state.blink = Some(now);
            }
            let since = now.duration_since(state.blink.unwrap_or(now));
            if self.is_window_active() {
                if (since.as_millis() / BLINK.as_millis()).is_multiple_of(2) {
                    self.scene.fill(caret, c.text);
                }
                let left = BLINK.as_millis() - since.as_millis() % BLINK.as_millis();
                self.repaint_after(Duration::from_millis(left as u64 + 1));
            }
        } else if state.blink.take().is_some() {
            out.left = true;
            state.typing = false;
        }
        self.scene.pop_clip();
        self.context.edits.insert(id, state);
        out
    }

    /// Selects everything in a text box, for one that opens with a proposal in it.
    pub fn select_all(&mut self, id: impl Into<Id>, text: &str) {
        let state = self.context.edits.entry(id.into()).or_default();
        (state.anchor, state.caret) = (0, text.len());
    }
}

pub(crate) fn shift_is_down() -> bool {
    // SAFETY: reads the keyboard state of this thread.
    unsafe { GetKeyState(VK_SHIFT.0.into()) < 0 }
}

/// A clear button for search boxes.
impl Ui<'_> {
    pub fn search_box(&mut self, id: impl Into<Id>, area: Rect, placeholder: &str, text: &mut String) -> bool {
        let id = id.into();
        let options = TextOptions { placeholder, icon: Some(icons::SEARCH), ..Default::default() };
        let clear = rect(area.right() - 28.0, area.y + 4.0, 24.0, area.h - 8.0);
        // The button lies on the box, so it has to look at the click first.
        let cleared = !text.is_empty()
            && self.is_hovered(clear)
            && matches!(self.context.event, Event::MouseDown { button: crate::ui::MouseButton::Left, .. });
        if cleared {
            text.clear();
            self.take_event();
            self.set_focus(id);
        }
        let response = self.text_box_with(id, area, placeholder, text, options);
        let escaped = response.focused && !text.is_empty() && self.take_key(|k| k.plain(VK_ESCAPE));
        if escaped {
            text.clear();
        }
        if !text.is_empty() {
            let hovered = self.is_hovered(clear);
            let color = if hovered { self.colors.text } else { self.colors.text_muted };
            let under = self.colors.input;
            self.scene.fill(clear.inset(1.0), under);
            self.icon(clear, icons::CLOSE, 10.0, color);
            if hovered {
                self.set_cursor(Cursor::Arrow);
            }
        }
        cleared || escaped || response.changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(code: VIRTUAL_KEY, ctrl: bool, shift: bool) -> Key {
        Key { code: code.0, ctrl, shift, alt: false }
    }

    #[test]
    fn edits_like_a_windows_text_box() {
        let mut text = String::from("Bonjour é漢字");
        let mut state = EditState { caret: text.len(), anchor: text.len(), ..Default::default() };
        assert_eq!(state.key(press(VK_BACK, false, false), &mut text, false), (true, true));
        assert_eq!(text, "Bonjour é漢");
        state.key(press(VK_LEFT, true, false), &mut text, false);
        assert_eq!(state.caret, 8);
        state.key(press(VK_END, false, true), &mut text, false);
        state.replace(&mut text, "x", true);
        assert_eq!(text, "Bonjour x");
        state.replace(&mut text, "y", true);
        state.replace(&mut text, "z", true);
        assert_eq!(text, "Bonjour xyz");
        assert!(state.step(&mut text, true));
        assert_eq!(text, "Bonjour x", "letters typed in a row are one step");
        assert!(state.step(&mut text, true));
        assert_eq!(text, "Bonjour é漢");
        assert!(state.step(&mut text, false));
        assert_eq!(text, "Bonjour x");
    }

    #[test]
    fn read_only_text_cannot_change() {
        let mut text = String::from("abc");
        let mut state = EditState { caret: 3, anchor: 0, ..Default::default() };
        assert_eq!(state.key(press(VK_DELETE, false, false), &mut text, true), (false, false));
        assert_eq!(text, "abc");
    }

    #[test]
    fn survives_text_replaced_from_outside() {
        let mut state = EditState { caret: 9, anchor: 2, ..Default::default() };
        state.fit("é漢");
        assert_eq!((state.caret, state.anchor), (5, 2));
        state.fit("");
        assert_eq!((state.caret, state.anchor), (0, 0));
    }
}
