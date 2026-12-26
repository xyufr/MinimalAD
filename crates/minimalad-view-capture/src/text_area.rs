//! Text with several lines that can be edited: annotations on a screenshot, and recognized text.

use std::ops::Range;
use std::time::{Duration, Instant};

use minimalad_toolkit::dialogs::{clipboard_text, set_clipboard_text};
use minimalad_toolkit::renderer::TextEngine;
use minimalad_toolkit::text_box::{after, before, word_after, word_before};
use minimalad_toolkit::ui::{Cursor, NodeInfo};
use minimalad_toolkit::{Color, Event, Id, Key, Rect, Role, Size, TextStyle, Ui, rect};
use windows::Win32::UI::Input::KeyboardAndMouse::*;

const BLINK: u128 = 530;
const MOST_UNDO: usize = 100;
/// Long lines are measured in pieces.
const PIECE: usize = 400;

#[derive(Clone, Copy, Debug)]
pub struct Look {
    pub style: TextStyle,
    pub color: Color,
    pub selection: Color,
    pub line_height: f32,
    /// Lines break at the right edge of the area.
    pub wrap: bool,
}

#[derive(Default)]
pub struct TextArea {
    text: String,
    caret: usize,
    anchor: usize,
    /// Where the caret wants to be while it moves up and down.
    goal: Option<f32>,
    undo: Vec<(String, usize)>,
    redo: Vec<(String, usize)>,
    typing: bool,
    /// The lines on the screen as ranges of the text.
    lines: Vec<Range<usize>>,
    /// Width and font size the lines were made for.
    made_for: Option<(f32, f32)>,
    blink: Option<Instant>,
}

impl TextArea {
    pub fn new(text: &str) -> Self {
        Self { text: text.replace("\r\n", "\n").replace('\r', "\n"), ..Self::default() }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn selected(&self) -> &str {
        &self.text[self.selection()]
    }

    fn selection(&self) -> Range<usize> {
        self.caret.min(self.anchor)..self.caret.max(self.anchor)
    }

    /// Room the text needs. Up to date after [`TextArea::layout`].
    pub fn size(&self, engine: &TextEngine, look: &Look) -> Size {
        let w = self.lines.iter().map(|l| engine.measure(&self.text[l.clone()], &look.style, 0.0).w);
        Size { w: w.fold(0.0, f32::max), h: look.line_height * self.lines.len().max(1) as f32 }
    }

    pub fn height(&self, look: &Look) -> f32 {
        look.line_height * self.lines.len().max(1) as f32
    }

    pub fn layout(&mut self, engine: &TextEngine, width: f32, look: &Look) {
        let width = if look.wrap { width.max(look.style.size * 2.0) } else { f32::MAX };
        if self.made_for != Some((width, look.style.size)) {
            self.made_for = Some((width, look.style.size));
            self.lines = break_lines(engine, &self.text, &look.style, width);
        }
    }

    fn save(&mut self, typing: bool) {
        if !(typing && self.typing) {
            self.undo.push((self.text.clone(), self.caret));
            if self.undo.len() > MOST_UNDO {
                self.undo.remove(0);
            }
        }
        self.redo.clear();
        self.typing = typing;
    }

    fn replace(&mut self, with: &str, typing: bool) {
        self.save(typing && self.selection().is_empty());
        let range = self.selection();
        self.text.replace_range(range.clone(), with);
        self.caret = range.start + with.len();
        self.anchor = self.caret;
        self.goal = None;
        self.made_for = None;
    }

    fn step(&mut self, back: bool) {
        let (from, to) = if back { (&mut self.undo, &mut self.redo) } else { (&mut self.redo, &mut self.undo) };
        if let Some((text, caret)) = from.pop() {
            to.push((std::mem::replace(&mut self.text, text), self.caret));
            self.caret = caret.min(self.text.len());
            self.anchor = self.caret;
            self.typing = false;
            self.made_for = None;
        }
    }

    fn go(&mut self, to: usize, select: bool) {
        self.caret = to;
        if !select {
            self.anchor = to;
        }
        self.typing = false;
        self.goal = None;
    }

    fn line_of(&self, at: usize) -> usize {
        self.lines.iter().rposition(|l| l.start <= at).unwrap_or(0)
    }

    fn line(&self, index: usize) -> &str {
        self.lines.get(index).map_or("", |l| &self.text[l.clone()])
    }

    fn x_of(&self, engine: &TextEngine, style: &TextStyle, at: usize) -> f32 {
        let line = self.line_of(at);
        let start = self.lines.get(line).map_or(0, |l| l.start);
        engine.caret_x(self.line(line), style, (at - start).min(self.line(line).len()))
    }

    fn at_point(&self, engine: &TextEngine, look: &Look, x: f32, y: f32) -> usize {
        let line = ((y / look.line_height).max(0.0) as usize).min(self.lines.len().saturating_sub(1));
        self.lines.get(line).map_or(0, |l| {
            let at = l.start + engine.index_at(&self.text[l.clone()], &look.style, x);
            // Behind the last character of a wrapped line would be the start of the next one.
            let wrapped = self.lines.get(line + 1).is_some_and(|next| next.start == l.end);
            if wrapped && at == l.end && at > l.start { before(&self.text, at) } else { at }
        })
    }

    fn up_down(&mut self, engine: &TextEngine, look: &Look, lines: isize, select: bool) {
        let x = self.goal.unwrap_or_else(|| self.x_of(engine, &look.style, self.caret));
        let to = self.line_of(self.caret) as isize + lines;
        let at = if to < 0 {
            0
        } else if to as usize >= self.lines.len() {
            self.text.len()
        } else {
            self.at_point(engine, look, x, (to as f32 + 0.5) * look.line_height)
        };
        self.go(at, select);
        self.goal = Some(x);
    }

    /// Whether the key was used.
    fn key(&mut self, engine: &TextEngine, look: &Look, key: Key, read_only: bool) -> bool {
        if key.alt {
            return false;
        }
        let selection = self.selection();
        let code = VIRTUAL_KEY(key.code);
        let line = self.lines.get(self.line_of(self.caret)).cloned().unwrap_or(0..0);
        match code {
            VK_LEFT if !key.shift && !key.ctrl && !selection.is_empty() => self.go(selection.start, false),
            VK_RIGHT if !key.shift && !key.ctrl && !selection.is_empty() => self.go(selection.end, false),
            VK_LEFT if key.ctrl => self.go(word_before(&self.text, self.caret), key.shift),
            VK_RIGHT if key.ctrl => self.go(word_after(&self.text, self.caret), key.shift),
            VK_LEFT => self.go(before(&self.text, self.caret), key.shift),
            VK_RIGHT => self.go(after(&self.text, self.caret), key.shift),
            VK_UP => self.up_down(engine, look, -1, key.shift),
            VK_DOWN => self.up_down(engine, look, 1, key.shift),
            VK_PRIOR => self.up_down(engine, look, -12, key.shift),
            VK_NEXT => self.up_down(engine, look, 12, key.shift),
            VK_HOME => self.go(if key.ctrl { 0 } else { line.start }, key.shift),
            VK_END => self.go(if key.ctrl { self.text.len() } else { line.end }, key.shift),
            _ if key.ctrl('A') => {
                self.go(self.text.len(), true);
                self.anchor = 0;
            }
            _ if key.ctrl('C') || (key.ctrl && code == VK_INSERT) => self.copy(),
            _ if read_only => return false,
            VK_RETURN if !key.ctrl => self.replace("\n", false),
            VK_BACK | VK_DELETE => {
                if selection.is_empty() {
                    self.anchor = match (code == VK_BACK, key.ctrl) {
                        (true, false) => before(&self.text, self.caret),
                        (true, true) => word_before(&self.text, self.caret),
                        (false, false) => after(&self.text, self.caret),
                        (false, true) => word_after(&self.text, self.caret),
                    };
                }
                if !self.selection().is_empty() {
                    self.replace("", false);
                }
            }
            _ if key.ctrl('X') => {
                self.copy();
                if !selection.is_empty() {
                    self.replace("", false);
                }
            }
            _ if key.ctrl('V') || (key.shift && code == VK_INSERT) => {
                if let Some(text) = clipboard_text() {
                    let text = text.replace("\r\n", "\n").replace('\r', "\n");
                    let text: String = text.chars().filter(|c| *c == '\n' || !c.is_control()).collect();
                    self.replace(&text, false);
                }
            }
            _ if key.ctrl('Z') => self.step(!key.shift),
            _ if key.ctrl('Y') => self.step(false),
            _ => return false,
        }
        true
    }

    fn copy(&self) {
        if !self.selected().is_empty() {
            set_clipboard_text(&self.selected().replace('\n', "\r\n"));
        }
    }

    /// Shows the text at the top left of `area` and lets the user edit it. Returns the place of the caret within the
    /// text when it moved, so that the caller can scroll to it.
    pub fn ui(
        &mut self,
        ui: &mut Ui<'_>,
        id: Id,
        area: Rect,
        name: &str,
        look: &Look,
        read_only: bool,
    ) -> Option<Range<f32>> {
        let engine = ui.text_engine().clone();
        self.layout(&engine, area.w, look);
        let mut info = NodeInfo::new(Role::Edit, name).value(self.text.clone());
        info.keyboard_click = false;
        let response = ui.interact(id, area, info);
        let old = (self.caret, self.anchor, self.text.len());

        let mouse = ui.mouse().unwrap_or_default();
        let hit = |s: &Self| s.at_point(&engine, look, mouse.x - area.x, mouse.y - area.y);
        if response.double_clicked {
            let at = hit(self);
            self.anchor = word_before(&self.text, after(&self.text, at));
            let end = self.text[at..].find(|c: char| !c.is_alphanumeric()).map_or(self.text.len(), |n| at + n);
            self.caret = end.max(self.anchor);
        } else if response.pressed {
            // SAFETY: reads the keyboard state of this thread.
            let shift = unsafe { GetKeyState(VK_SHIFT.0.into()) < 0 };
            self.go(hit(self), shift);
        } else if response.held && *ui.event() == Event::None {
            let from = ui.press_origin();
            if (from.x - mouse.x).abs() + (from.y - mouse.y).abs() > 3.0 {
                self.caret = hit(self);
            }
        }
        if response.focused {
            match ui.event().clone() {
                Event::Key(key) if self.key(&engine, look, key, read_only) => {
                    ui.take_event();
                }
                Event::Char(c) if !read_only => {
                    self.replace(c.encode_utf8(&mut [0; 4]), true);
                    ui.take_event();
                }
                _ => {}
            }
        }
        if let Event::SetValue(target, value) = ui.event().clone()
            && target == id
            && !read_only
        {
            (self.anchor, self.caret) = (0, self.text.len());
            self.replace(&value.replace("\r\n", "\n"), false);
            ui.take_event();
        }
        self.layout(&engine, area.w, look);
        if response.hovered {
            ui.set_cursor(Cursor::Text);
        }

        let selection = self.selection();
        let clip = ui.scene.clip();
        for (i, line) in self.lines.iter().enumerate() {
            let y = area.y + look.line_height * i as f32;
            if y + look.line_height < clip.y || y > clip.bottom() {
                continue;
            }
            let text = &self.text[line.clone()];
            let width = engine.measure(text, &look.style, 0.0).w;
            let (from, to) = (selection.start.max(line.start), selection.end.min(line.end));
            if selection.start <= line.end && selection.end > line.start && from <= to {
                let left = engine.caret_x(text, &look.style, from - line.start);
                // The line break is marked with a little more.
                let more = if selection.end > line.end { 5.0 } else { 0.0 };
                let right = engine.caret_x(text, &look.style, to - line.start) + more;
                ui.scene.fill(rect(area.x + left, y, right - left, look.line_height), look.selection);
            }
            ui.scene.text(rect(area.x, y, width + 2.0, look.line_height), text, look.style, look.color);
        }

        let line = self.line_of(self.caret);
        let top = look.line_height * line as f32;
        let moved = old != (self.caret, self.anchor, self.text.len());
        if response.focused {
            let x = area.x + self.x_of(&engine, &look.style, self.caret);
            let caret =
                rect((x * ui.scale).round() / ui.scale, area.y + top, 1.0_f32.max(1.0 / ui.scale), look.line_height);
            ui.set_text_caret(caret);
            let now = ui.now();
            if moved || self.blink.is_none() {
                self.blink = Some(now);
            }
            let since = now.duration_since(self.blink.unwrap_or(now)).as_millis();
            if ui.is_window_active() {
                if (since / BLINK).is_multiple_of(2) {
                    ui.scene.fill(caret, look.color);
                }
                ui.repaint_after(Duration::from_millis((BLINK - since % BLINK) as u64 + 1));
            }
        } else {
            self.blink = None;
        }
        moved.then_some(top..top + look.line_height)
    }
}

/// East Asian text may break between any two characters.
fn is_wide(c: char) -> bool {
    matches!(u32::from(c), 0x2E80..=0x9FFF | 0xAC00..=0xD7FF | 0xF900..=0xFAFF | 0xFF00..=0xFFEF | 0x20000..=0x3FFFF)
}

fn break_lines(engine: &TextEngine, text: &str, style: &TextStyle, width: f32) -> Vec<Range<usize>> {
    let mut lines = Vec::new();
    let mut start = 0;
    for paragraph in text.split('\n') {
        let end = start + paragraph.len();
        let mut at = start;
        while width < f32::MAX && at < end {
            let piece = text[at..end].char_indices().nth(PIECE).map_or(end, |(i, _)| at + i);
            let part = &text[at..piece];
            if engine.measure(part.trim_end(), style, 0.0).w <= width {
                if piece == end {
                    break;
                }
                // Wide areas: take what was measured and go on.
                lines.push(at..piece);
                at = piece;
                continue;
            }
            let mut fits = engine.index_at(part, style, width);
            if engine.caret_x(part, style, fits) > width {
                fits = before(part, fits);
            }
            let cut = part[..fits]
                .char_indices()
                .rev()
                .find(|(i, c)| {
                    let next = part[i + c.len_utf8()..].chars().next();
                    c.is_whitespace() || is_wide(*c) || next.is_some_and(is_wide)
                })
                .map_or(fits, |(i, c)| i + c.len_utf8());
            // A space that does not fit any more stays at the end of the line.
            let spaces = part[fits..].len() - part[fits..].trim_start().len();
            let cut = if spaces > 0 { fits + spaces } else { cut };
            let cut = if cut == 0 { after(part, 0) } else { cut };
            lines.push(at..at + cut);
            at += cut;
        }
        lines.push(at..end);
        start = end + 1;
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use minimalad_toolkit::window::text_engine;

    fn look(wrap: bool) -> Look {
        let style = TextStyle::size(13.0).top();
        Look { style, color: Color::BLACK, selection: Color::BLACK, line_height: 18.0, wrap }
    }

    #[test]
    fn lines_cover_the_text_and_fit() {
        let engine = text_engine();
        let text =
            "Some words that wrap, a 漢字漢字漢字漢字漢字 part\n\nAveryveryveryveryverylongwordwithoutspaces end \n";
        let mut area = TextArea::new(text);
        area.layout(&engine, 90.0, &look(true));
        let mut at = 0;
        for line in &area.lines {
            assert!(line.start == at || (line.start == at + 1 && text.as_bytes()[at] == b'\n'), "{line:?}");
            let w = engine.measure(text[line.clone()].trim_end(), &look(true).style, 0.0).w;
            assert!(w <= 91.0, "{:?} {w}", &text[line.clone()]);
            at = line.end;
        }
        assert_eq!(at, text.len());
        assert!(area.lines.len() > 8);
        area.layout(&engine, 90.0, &look(false));
        assert_eq!(area.lines.len(), 4);
        // Longer than one measured piece.
        let long = "word ".repeat(500);
        let mut area = TextArea::new(&long);
        area.layout(&engine, 400.0, &look(true));
        assert!(area.lines.iter().all(|l| engine.measure(&long[l.clone()], &look(true).style, 0.0).w < 405.0));
    }

    #[test]
    fn keys_move_and_edit() {
        let engine = text_engine();
        let look = look(false);
        let key = |code: VIRTUAL_KEY, ctrl, shift| Key { code: code.0, ctrl, shift, alt: false };
        let mut area = TextArea::new("first\r\nsecond line\nx");
        area.layout(&engine, 0.0, &look);
        area.key(&engine, &look, key(VK_END, false, false), false);
        area.key(&engine, &look, key(VK_DOWN, false, false), false);
        area.key(&engine, &look, key(VK_DOWN, false, false), false);
        assert_eq!(area.caret, area.text.len());
        area.key(&engine, &look, key(VK_UP, false, false), false);
        assert_eq!(area.line_of(area.caret), 1);
        assert!(area.caret > 8, "the wish to be further right is kept");
        area.key(&engine, &look, key(VK_HOME, false, true), false);
        area.replace("2nd", false);
        area.layout(&engine, 0.0, &look);
        assert!(area.text().starts_with("first\n2nd"));
        area.key(&engine, &look, key(VK_RETURN, false, false), false);
        area.layout(&engine, 0.0, &look);
        assert_eq!(area.lines.len(), 4);
        area.step(true);
        area.step(true);
        assert_eq!(area.text(), "first\nsecond line\nx");
        assert!(!area.key(&engine, &look, key(VK_BACK, false, false), true), "read only");
        area.key(&engine, &look, key(VK_A, true, false), false);
        assert_eq!(area.selected(), area.text());
    }
}
