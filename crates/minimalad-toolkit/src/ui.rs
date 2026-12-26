//! One frame of a window: input, focus, animation, layout helpers and scrolling.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::rc::Rc;
use std::time::{Duration, Instant};

use minimalad_renderer::{Color, Point, Rect, Scene, Size, TextEngine, TextStyle, rect};
use windows::Win32::UI::Input::KeyboardAndMouse as vk;

use crate::executor::Waker;
use crate::overlay::{OpenMenu, PopupResult, Tooltip};
use crate::theme::{self, Palette};

/// Names a widget. The same widget must get the same id in every frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Id(pub u64);

impl Id {
    pub fn new(name: impl Hash) -> Self {
        let mut hasher = std::hash::DefaultHasher::new();
        name.hash(&mut hasher);
        Id(hasher.finish())
    }

    pub fn with(self, part: impl Hash) -> Self {
        Self::new((self.0, Self::new(part).0))
    }
}

impl From<&str> for Id {
    fn from(name: &str) -> Self {
        Id::new(name)
    }
}

impl From<(&str, usize)> for Id {
    fn from((name, index): (&str, usize)) -> Self {
        Id::new(name).with(index)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseButton {
    Left,
    Right,
    Middle,
}

/// A key press. `code` is the virtual key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Key {
    pub code: u16,
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
}

impl Key {
    pub fn is(&self, code: vk::VIRTUAL_KEY) -> bool {
        self.code == code.0
    }
    pub fn plain(&self, code: vk::VIRTUAL_KEY) -> bool {
        self.is(code) && !self.ctrl && !self.shift && !self.alt
    }
    pub fn ctrl(&self, letter: char) -> bool {
        self.ctrl && !self.alt && u32::from(self.code) == letter.to_ascii_uppercase() as u32
    }
}

/// What happened. Each event gets its own pass through `View::ui`; painting is another pass without an event.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Event {
    #[default]
    None,
    MouseDown {
        button: MouseButton,
        clicks: u32,
    },
    MouseUp {
        button: MouseButton,
    },
    /// In lines; positive is away from the user.
    Wheel {
        lines: f32,
        horizontal: bool,
    },
    Key(Key),
    Char(char),
    /// From a screen reader or another automation client.
    Invoke(Id),
    SetValue(Id, String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Text,
    Button,
    CheckBox,
    RadioButton,
    ComboBox,
    Edit,
    Link,
    Tab,
    ListItem,
    Row,
    Header,
    MenuItem,
    Image,
    Slider,
    ProgressBar,
    Group,
    Dialog,
}

/// A widget as assistive technology and the keyboard see it.
#[derive(Clone, Debug, PartialEq)]
pub struct Node {
    pub id: Id,
    pub role: Role,
    pub name: Rc<str>,
    pub value: Option<Rc<str>>,
    pub help: Option<Rc<str>>,
    /// Part that can be seen.
    pub rect: Rect,
    /// Whole widget, also where it is scrolled out of view.
    pub full: Rect,
    pub focusable: bool,
    pub enabled: bool,
    pub checked: Option<bool>,
    pub selected: Option<bool>,
    /// Arrow keys move between members of the same group. Zero means none.
    pub group: u64,
    pub(crate) layer: u8,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Response {
    pub hovered: bool,
    /// The left button went down on it and is still down.
    pub held: bool,
    /// By mouse, keyboard or automation.
    pub clicked: bool,
    pub double_clicked: bool,
    pub right_clicked: bool,
    /// The left button went down on it in this event.
    pub pressed: bool,
    pub focused: bool,
    pub rect: Rect,
}

#[derive(Clone, Copy)]
struct Animation {
    from: f32,
    to: f32,
    begun: Instant,
    duration: f32,
    seen: u64,
}

#[derive(Clone, Copy, Default)]
struct Scroll {
    offset: f32,
    target: f32,
    content: f32,
}

/// Mouse cursor shapes a widget can ask for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Cursor {
    #[default]
    Arrow,
    Hand,
    Text,
    Cross,
    Move,
    SizeWe,
    SizeNs,
    SizeNwse,
    SizeNesw,
    Hidden,
}

/// Everything of a window that lasts longer than one frame.
pub struct Context {
    pub(crate) event: Event,
    pub(crate) mouse: Option<Point>,
    pub(crate) left_down: bool,
    pub(crate) focus: Option<Id>,
    /// The ring around the focus is only drawn for people who use the keyboard.
    pub(crate) focus_visible: bool,
    pub(crate) reveal_focus: bool,
    pub(crate) window_active: bool,
    pub(crate) maximized: bool,
    pub(crate) active: Option<Id>,
    pub(crate) press_origin: Point,
    /// Where the mouse was since the last pass, while the left button is down.
    pub(crate) mouse_trail: Vec<Point>,
    pub(crate) nodes: Vec<Node>,
    /// Ids of this frame. Kept for its memory only.
    known: HashSet<u64>,
    pub(crate) last_nodes: Rc<Vec<Node>>,
    /// Areas that want a new frame for every mouse move, such as charts.
    pub(crate) tracked: Vec<Rect>,
    /// Empty title bar areas that move the window.
    pub(crate) drag_areas: Vec<Rect>,
    pub(crate) caption: [Rect; 3],
    pub(crate) caption_hot: Option<usize>,
    pub(crate) caption_down: Option<usize>,
    pub(crate) now: Instant,
    pub(crate) frame: u64,
    animations: HashMap<Id, Animation>,
    scrolls: HashMap<Id, Scroll>,
    pub(crate) edits: HashMap<Id, crate::text_box::EditState>,
    /// The next frame is needed right away, or after this time.
    pub(crate) animating: bool,
    pub(crate) wake_after: Option<Duration>,
    pub(crate) menu: Option<OpenMenu>,
    pub(crate) popup_result: Option<PopupResult>,
    pub(crate) menu_rect: Rect,
    pub(crate) modal: Option<Id>,
    pub(crate) modal_seen: Option<Id>,
    pub(crate) tooltip: Option<Tooltip>,
    pub(crate) tooltip_wanted: Option<(Id, Rect, Rc<str>)>,
    pub(crate) cursor: Cursor,
    pub(crate) caret: Option<Rect>,
    pub(crate) waker: Waker,
    pub(crate) text: Rc<TextEngine>,
    /// The mouse moved since the last frame.
    pub(crate) mouse_moved: bool,
    pub(crate) window: isize,
}

impl Context {
    pub(crate) fn new(waker: Waker, text: Rc<TextEngine>) -> Self {
        Self {
            event: Event::None,
            mouse: None,
            left_down: false,
            focus: None,
            focus_visible: false,
            reveal_focus: false,
            window_active: true,
            maximized: false,
            active: None,
            press_origin: Point::default(),
            mouse_trail: Vec::new(),
            nodes: Vec::new(),
            known: HashSet::new(),
            last_nodes: Rc::default(),
            tracked: Vec::new(),
            drag_areas: Vec::new(),
            caption: [Rect::EMPTY; 3],
            caption_hot: None,
            caption_down: None,
            now: Instant::now(),
            frame: 0,
            animations: HashMap::new(),
            scrolls: HashMap::new(),
            edits: HashMap::new(),
            animating: false,
            wake_after: None,
            menu: None,
            popup_result: None,
            menu_rect: Rect::EMPTY,
            modal: None,
            modal_seen: None,
            tooltip: None,
            tooltip_wanted: None,
            cursor: Cursor::Arrow,
            caret: None,
            waker,
            text,
            mouse_moved: false,
            window: 0,
        }
    }

    pub(crate) fn begin(&mut self, event: Event) {
        self.now = Instant::now();
        self.frame += 1;
        self.event = event;
        self.nodes.clear();
        self.tracked.clear();
        self.drag_areas.clear();
        self.caption = [Rect::EMPTY; 3];
        self.animating = false;
        self.wake_after = None;
        self.cursor = Cursor::Arrow;
        self.caret = None;
        self.modal_seen = None;
        self.tooltip_wanted = None;
        match &self.event {
            Event::MouseDown { button, .. } => {
                self.left_down |= *button == MouseButton::Left;
                self.press_origin = self.mouse.unwrap_or_default();
                self.focus_visible = false;
                self.tooltip = None;
            }
            Event::Key(_) => self.tooltip = None,
            _ => {}
        }
    }

    pub(crate) fn end(&mut self) {
        if matches!(self.event, Event::MouseDown { .. }) && self.active.is_none() && self.menu.is_none() {
            // A click on nothing takes the focus away.
            let on_focus = self
                .mouse
                .zip(self.focus)
                .is_some_and(|(mouse, focus)| self.nodes.iter().any(|n| n.id == focus && n.rect.contains(mouse)));
            if !on_focus {
                self.focus = None;
            }
        }
        if matches!(self.event, Event::MouseUp { button: MouseButton::Left }) {
            self.left_down = false;
            self.active = None;
        }
        self.modal = self.modal_seen;
        self.reveal_focus = false;
        self.event = Event::None;
        // Assistive programs walk from node to node by id. With the same id twice they would walk in circles for ever.
        self.known.clear();
        let known = &mut self.known;
        self.nodes.retain(|n| {
            let is_new = known.insert(n.id.0);
            debug_assert!(is_new || n.role == Role::Text, "two widgets have the id of {:?}", n.name);
            is_new
        });
        self.last_nodes = Rc::new(std::mem::take(&mut self.nodes));
        if self.focus.is_some_and(|f| !self.last_nodes.iter().any(|n| n.id == f)) {
            self.focus = None;
        }
        if self.frame.is_multiple_of(256) {
            let frame = self.frame;
            self.animations.retain(|_, a| frame - a.seen < 256);
        }
    }

    /// Tab, or arrow keys within a group. Returns false when there is nowhere to go.
    pub(crate) fn move_focus(&mut self, forward: bool, within_group: bool) -> bool {
        let top = self.last_nodes.iter().map(|n| n.layer).max().unwrap_or(0);
        let nodes: Vec<&Node> = self.last_nodes.iter().filter(|n| n.focusable && n.enabled && n.layer == top).collect();
        if nodes.is_empty() {
            return false;
        }
        let at = nodes.iter().position(|n| Some(n.id) == self.focus);
        let next = if within_group {
            let Some(at) = at.filter(|at| nodes[*at].group != 0) else {
                return false;
            };
            let group = nodes[at].group;
            let found = if forward {
                (at + 1..nodes.len()).find(|i| nodes[*i].group == group)
            } else {
                (0..at).rev().find(|i| nodes[*i].group == group)
            };
            match found {
                Some(next) => next,
                None => return false,
            }
        } else {
            match (at, forward) {
                (Some(at), true) => (at + 1) % nodes.len(),
                (Some(at), false) => (at + nodes.len() - 1) % nodes.len(),
                (None, true) => 0,
                (None, false) => nodes.len() - 1,
            }
        };
        self.focus = Some(nodes[next].id);
        self.focus_visible = true;
        self.reveal_focus = true;
        true
    }
}

/// Handed to [`crate::View::ui`]. Draws, and answers what the user did.
pub struct Ui<'a> {
    pub scene: &'a mut Scene,
    pub colors: Palette,
    pub size: Size,
    /// Device pixels per unit.
    pub scale: f32,
    /// The desktop shines through where nothing is drawn.
    pub see_through: bool,
    pub(crate) context: &'a mut Context,
    pub(crate) layer: u8,
    pub(crate) disabled: bool,
}

impl<'a> Ui<'a> {
    pub(crate) fn new(scene: &'a mut Scene, context: &'a mut Context, size: Size, scale: f32) -> Self {
        Self { scene, colors: theme::palette(), size, scale, see_through: false, context, layer: 0, disabled: false }
    }

    pub fn bounds(&self) -> Rect {
        rect(0.0, 0.0, self.size.w, self.size.h)
    }

    pub fn event(&self) -> &Event {
        &self.context.event
    }

    /// Marks the event as used, so that no other widget reacts to it.
    pub fn take_event(&mut self) -> Event {
        std::mem::take(&mut self.context.event)
    }

    /// The key of this event, when `wanted` agrees. The event counts as used then.
    pub fn take_key(&mut self, wanted: impl Fn(&Key) -> bool) -> bool {
        match self.context.event {
            Event::Key(key) if wanted(&key) && self.is_reachable() => {
                self.context.event = Event::None;
                true
            }
            _ => false,
        }
    }

    pub fn mouse(&self) -> Option<Point> {
        self.context.mouse
    }

    /// Where the pressed mouse button went down.
    pub fn press_origin(&self) -> Point {
        self.context.press_origin
    }

    /// All places of the mouse since the last pass, up to the current one, while the left button is down. Several
    /// moves can share a frame; drawing by hand needs every one.
    pub fn mouse_trail(&self) -> &[Point] {
        &self.context.mouse_trail
    }

    pub fn is_left_down(&self) -> bool {
        self.context.left_down
    }

    pub fn now(&self) -> Instant {
        self.context.now
    }

    pub fn text_engine(&self) -> &Rc<TextEngine> {
        &self.context.text
    }

    pub fn waker(&self) -> &Waker {
        &self.context.waker
    }

    /// The window, as owner of file pickers and native menus.
    pub fn hwnd(&self) -> windows::Win32::Foundation::HWND {
        windows::Win32::Foundation::HWND(self.context.window as _)
    }

    pub fn is_window_active(&self) -> bool {
        self.context.window_active
    }

    pub fn set_cursor(&mut self, cursor: Cursor) {
        self.context.cursor = cursor;
    }

    /// Where text is written, so that the candidate list of an input method appears there. For own text editors.
    pub fn set_text_caret(&mut self, caret: Rect) {
        self.context.caret = Some(caret);
    }

    pub fn focus(&self) -> Option<Id> {
        self.context.focus
    }

    pub fn set_focus(&mut self, id: impl Into<Id>) {
        self.context.focus = Some(id.into());
    }

    /// Draw again soon although no input came, for clocks and spinners.
    pub fn repaint_after(&mut self, delay: Duration) {
        let sooner = self.context.wake_after.map_or(delay, |d| d.min(delay));
        self.context.wake_after = Some(sooner);
    }

    /// Everything inside is grayed out and does not react.
    pub fn enabled<R>(&mut self, enabled: bool, content: impl FnOnce(&mut Self) -> R) -> R {
        let before = self.disabled;
        self.disabled |= !enabled;
        let result = content(self);
        self.disabled = before;
        result
    }

    pub fn is_disabled(&self) -> bool {
        self.disabled
    }

    /// Whether widgets on this layer get input: nothing does below a dialog, and nothing under an open menu.
    pub(crate) fn is_reachable(&self) -> bool {
        let layer = if self.context.modal.is_some() { 1 } else { 0 };
        self.layer >= layer && (self.layer == 2 || self.context.menu.is_none())
    }

    /// The mouse is over the visible part of `area` and nothing covers it.
    pub fn is_hovered(&self, area: Rect) -> bool {
        let Some(mouse) = self.context.mouse else {
            return false;
        };
        self.is_reachable() && area.intersect(&self.scene.clip()).contains(mouse)
    }

    /// A new frame for each mouse move over `area`. Returns the mouse position when it is there.
    pub fn track_mouse(&mut self, area: Rect) -> Option<Point> {
        self.context.tracked.push(area.intersect(&self.scene.clip()));
        self.is_hovered(area).then_some(self.context.mouse).flatten()
    }

    /// A value that glides to `target`.
    pub fn animate(&mut self, id: impl Into<Id>, target: f32, milliseconds: u32) -> f32 {
        let (now, frame) = (self.context.now, self.context.frame);
        let still = !theme::animations_enabled();
        let a = self.context.animations.entry(id.into()).or_insert(Animation {
            from: target,
            to: target,
            begun: now,
            duration: 0.0,
            seen: frame,
        });
        a.seen = frame;
        let value = |a: &Animation| {
            if a.duration <= 0.0 {
                return (a.to, false);
            }
            let t = now.duration_since(a.begun).as_secs_f32() / a.duration;
            if t >= 1.0 {
                return (a.to, false);
            }
            // Fast start, soft landing.
            let eased = 1.0 - (1.0 - t).powi(3);
            (a.from + (a.to - a.from) * eased, true)
        };
        if a.to != target {
            a.from = value(a).0;
            a.to = target;
            a.begun = now;
            a.duration = if still { 0.0 } else { milliseconds as f32 / 1000.0 };
        }
        let (value, moving) = value(a);
        if !moving {
            a.duration = 0.0;
        }
        self.context.animating |= moving;
        value
    }

    /// Sets the start of an animation, for things that appear.
    pub fn animate_from(&mut self, id: impl Into<Id>, start: f32, target: f32, milliseconds: u32) -> f32 {
        let id = id.into();
        if !self.context.animations.contains_key(&id) {
            self.animate(id, start, 0);
        }
        self.animate(id, target, milliseconds)
    }

    /// Registers a widget and answers what the user did with it.
    pub fn interact(&mut self, id: Id, area: Rect, node: NodeInfo<'_>) -> Response {
        let visible = area.intersect(&self.scene.clip());
        let enabled = !self.disabled;
        let hovered = self.is_hovered(area) && enabled;
        let focusable = node.focusable && enabled;
        let reachable = self.is_reachable();
        self.context.nodes.push(Node {
            id,
            role: node.role,
            name: Rc::from(&*node.name),
            value: node.value.map(|v| Rc::from(&*v)),
            help: None,
            rect: visible,
            full: area,
            focusable,
            enabled,
            checked: node.checked,
            selected: node.selected,
            group: node.group,
            layer: self.layer,
        });
        let mut response = Response { hovered, rect: area, ..Response::default() };
        let c = &mut *self.context;
        if enabled {
            match &c.event {
                Event::MouseDown { button: MouseButton::Left, clicks } if hovered => {
                    c.active = Some(id);
                    if focusable {
                        c.focus = Some(id);
                    }
                    response.pressed = true;
                    response.double_clicked = *clicks == 2;
                }
                Event::MouseUp { button: MouseButton::Left } if hovered && c.active == Some(id) => {
                    response.clicked = true;
                }
                Event::MouseUp { button: MouseButton::Right } if hovered => response.right_clicked = true,
                Event::Key(key)
                    if reachable
                        && c.focus == Some(id)
                        && node.keyboard_click
                        && (key.plain(vk::VK_RETURN) || key.plain(vk::VK_SPACE)) =>
                {
                    response.clicked = true;
                    c.event = Event::None;
                }
                Event::Invoke(target) if reachable && *target == id => {
                    response.clicked = true;
                    c.event = Event::None;
                }
                _ => {}
            }
        }
        response.focused = c.focus == Some(id);
        response.held = c.left_down && c.active == Some(id);
        response
    }

    /// Text for assistive technology about the widget that was just added.
    pub(crate) fn describe_last(&mut self, help: &str) {
        if let Some(node) = self.context.nodes.last_mut() {
            node.help = Some(help.into());
        }
    }

    /// Replaces the name of the widget that was just added, for one that shows less than its name.
    pub fn name_last(&mut self, name: &str) {
        if let Some(node) = self.context.nodes.iter_mut().rev().find(|n| n.role != Role::Text) {
            node.name = name.into();
        }
    }

    /// The ring around the focused widget, only while the keyboard is used.
    pub fn focus_ring(&mut self, response: &Response, radius: f32) {
        if response.focused && self.context.focus_visible && self.context.window_active {
            let color = self.colors.accent_text;
            self.scene.rounded(response.rect.outset(2.0), radius + 2.0, Color::TRANSPARENT, Some((2.0, color)));
        }
    }

    /// Shows `text` when the mouse rests on `area`.
    pub fn tooltip(&mut self, id: impl Into<Id>, area: Rect, text: impl Into<Rc<str>>) {
        if self.is_hovered(area) && !self.context.left_down {
            self.context.tooltip_wanted = Some((id.into(), area, text.into()));
        }
    }

    // --- Text -------------------------------------------------------------------------------------------------

    pub fn measure(&self, text: &str, style: &TextStyle, max_width: f32) -> Size {
        self.context.text.measure(text, style, max_width)
    }

    /// One line of text. When it is cut off, resting the mouse on it shows all of it.
    pub fn label(&mut self, area: Rect, text: impl AsRef<str>, style: TextStyle, color: Color) {
        let text = text.as_ref();
        if text.is_empty() {
            return;
        }
        let color = if self.disabled { color.fade(0.45) } else { color };
        if self.is_hovered(area) && !style.wrap && self.context.text.is_cut_off(text, &style, area.w) {
            self.tooltip(Id::new(text).with(area.y.to_bits()), area, text);
        }
        self.scene.text(area, text, style, color);
        self.read_out(area, text);
    }

    /// Wrapped text at the top of `area`. Returns the height it used.
    pub fn paragraph(&mut self, area: Rect, text: &str, style: TextStyle, color: Color) -> f32 {
        if text.is_empty() {
            return 0.0;
        }
        let style = style.wrapped();
        let height = self.measure(text, &style, area.w).h;
        self.label(rect(area.x, area.y, area.w, height), text, style, color);
        height
    }

    /// Makes drawn text known to screen readers.
    pub(crate) fn read_out(&mut self, area: Rect, text: &str) {
        let visible = area.intersect(&self.scene.clip());
        if visible.is_empty() {
            return;
        }
        self.context.nodes.push(Node {
            id: Id::new(text).with((area.x.to_bits(), area.y.to_bits())),
            role: Role::Text,
            name: text.into(),
            value: None,
            help: None,
            rect: visible,
            full: area,
            focusable: false,
            enabled: true,
            checked: None,
            selected: None,
            group: 0,
            layer: self.layer,
        });
    }

    pub fn icon(&mut self, area: Rect, glyph: &'static str, size: f32, color: Color) {
        let color = if self.disabled { color.fade(0.45) } else { color };
        self.scene.text(area, glyph, TextStyle::icon(size), color);
    }

    // --- Scrolling --------------------------------------------------------------------------------------------

    pub fn scroll_offset(&self, id: impl Into<Id>) -> f32 {
        self.context.scrolls.get(&id.into()).map_or(0.0, |s| s.offset)
    }

    pub fn scroll_to(&mut self, id: impl Into<Id>, offset: f32) {
        self.context.scrolls.entry(id.into()).or_default().target = offset.max(0.0);
    }

    /// Scrolls just far enough that `top..bottom` of the content can be seen.
    pub fn scroll_into_view(&mut self, id: impl Into<Id>, top: f32, bottom: f32, view: f32) {
        let s = self.context.scrolls.entry(id.into()).or_default();
        if top < s.target {
            s.target = top.max(0.0);
        } else if bottom > s.target + view {
            s.target = bottom - view;
        }
    }

    /// A clipped area whose content may be taller. `content` gets the space with the scroll position applied and
    /// returns the height it used.
    pub fn scroll(&mut self, id: impl Into<Id>, area: Rect, content: impl FnOnce(&mut Self, Rect) -> f32) {
        const GUTTER: f32 = 12.0;
        let id = id.into();
        let mut state = self.context.scrolls.get(&id).copied().unwrap_or_default();
        let overflows = state.content > area.h + 0.5;
        let width = if overflows { area.w - GUTTER } else { area.w };

        let first_node = self.context.nodes.len();
        self.scene.push_clip(area, 0.0);
        let used = content(self, rect(area.x, area.y - state.offset, width, area.h));
        self.scene.pop_clip();
        if let Some(moved) = self.context.scrolls.get(&id) {
            // `scroll_to` may have been called from inside.
            state.target = moved.target;
        }

        // Content first, so that a list inside a page gets the wheel before the page does.
        let most = (used - area.h).max(0.0);
        if let Event::Wheel { lines, horizontal: false } = self.context.event
            && most > 0.0
            && self.is_hovered(area)
        {
            let next = (state.target - lines * 40.0).clamp(0.0, most);
            if next != state.target {
                state.target = next;
                self.context.event = Event::None;
            }
        }
        if self.context.reveal_focus
            && let Some(node) = self.context.nodes[first_node..].iter().find(|n| Some(n.id) == self.context.focus)
        {
            let (top, bottom) = (node.full.y - area.y + state.offset, node.full.bottom() - area.y + state.offset);
            if top - 12.0 < state.target {
                state.target = top - 12.0;
            } else if bottom + 12.0 > state.target + area.h {
                state.target = bottom + 12.0 - area.h;
            }
        }
        if used != state.content {
            // The bar appears or goes away, which changes the width.
            let changed = overflows != (used > area.h + 0.5);
            state.content = used;
            self.context.animating |= changed;
        }
        state.target = state.target.clamp(0.0, most);

        if most > 0.0 {
            self.scroll_bar(id, area, &mut state, most);
        }

        let distance = state.target - state.offset;
        if distance.abs() < 0.5 || !theme::animations_enabled() {
            state.offset = state.target;
        } else {
            // At least one pixel, or rounding would undo a short step and the animation would never end.
            state.offset += (distance * 0.35).abs().max(1.0 / self.scale).copysign(distance);
            self.context.animating = true;
        }
        // Whole pixels keep the text sharp while scrolling.
        state.offset = (state.offset * self.scale).round() / self.scale;
        if (state.target - state.offset).abs() < 1.0 / self.scale {
            state.offset = state.target;
        }
        self.context.scrolls.insert(id, state);
    }

    fn scroll_bar(&mut self, id: Id, area: Rect, state: &mut Scroll, most: f32) {
        let track = rect(area.right() - 10.0, area.y + 2.0, 10.0, area.h - 4.0);
        let length = (track.h * area.h / (area.h + most)).max(28.0).min(track.h);
        let travel = (track.h - length).max(1.0);
        let bar = Id::with(id, "bar");
        let hovered = self.is_hovered(track);
        if hovered && matches!(self.context.event, Event::MouseDown { button: MouseButton::Left, .. }) {
            self.context.active = Some(bar);
            self.context.event = Event::None;
        }
        self.context.tracked.push(track);
        let dragging = self.context.left_down && self.context.active == Some(bar);
        if let (true, Some(mouse)) = (dragging, self.context.mouse) {
            state.target = ((mouse.y - track.y - length / 2.0) / travel * most).clamp(0.0, most);
            state.offset = state.target;
        }
        let wide = self.animate(bar.with("width"), if hovered || dragging { 6.0 } else { 3.0 }, 120);
        let thumb = rect(track.right() - wide - 1.0, track.y + travel * state.offset / most, wide, length);
        let color = self.colors.scroll_thumb.fade(if dragging { 1.0 } else { 0.85 });
        self.scene.rounded(thumb, wide / 2.0, color, None);
    }
}

/// How a widget presents itself to [`Ui::interact`].
pub struct NodeInfo<'t> {
    pub role: Role,
    pub name: Cow<'t, str>,
    pub value: Option<Cow<'t, str>>,
    pub focusable: bool,
    pub keyboard_click: bool,
    pub checked: Option<bool>,
    pub selected: Option<bool>,
    pub group: u64,
}

impl<'t> NodeInfo<'t> {
    pub fn new(role: Role, name: impl Into<Cow<'t, str>>) -> Self {
        Self {
            role,
            name: name.into(),
            value: None,
            focusable: true,
            keyboard_click: true,
            checked: None,
            selected: None,
            group: 0,
        }
    }
    pub fn value(mut self, value: impl Into<Cow<'t, str>>) -> Self {
        self.value = Some(value.into());
        self
    }
    pub fn checked(mut self, checked: bool) -> Self {
        self.checked = Some(checked);
        self
    }
    pub fn selected(mut self, selected: bool) -> Self {
        self.selected = Some(selected);
        self
    }
    pub fn group(mut self, name: impl Hash) -> Self {
        self.group = Id::new(name).0 | 1;
        self
    }
    /// Only for the mouse, because the keyboard has another way.
    pub fn mouse_only(mut self) -> Self {
        self.focusable = false;
        self
    }
}

/// Places items next to each other and starts a new line when the space runs out.
pub struct Flow {
    area: Rect,
    x: f32,
    y: f32,
    line: f32,
    gap: f32,
}

impl Flow {
    pub fn new(area: Rect, gap: f32) -> Self {
        Self { area, x: area.x, y: area.y, line: 0.0, gap }
    }

    pub fn place(&mut self, w: f32, h: f32) -> Rect {
        if self.x > self.area.x && self.x + w > self.area.right() + 0.5 {
            self.x = self.area.x;
            self.y += self.line + self.gap;
            self.line = 0.0;
        }
        let place = rect(self.x, self.y, w.min(self.area.w), h);
        self.x += w + self.gap;
        self.line = self.line.max(h);
        place
    }

    /// Height of all lines so far.
    pub fn height(&self) -> f32 {
        self.y + self.line - self.area.y
    }
}
