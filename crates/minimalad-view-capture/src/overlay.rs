//! The frozen screen over all monitors: choosing the area and drawing on it.
//!
//! All positions are in pixels of the screenshot, whatever the scale of each monitor is.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::{Rc, Weak};

use minimalad_capture::annotation::{
    self, Color as Rgb, DEFAULT_SIZE, MARKER_ALPHA, MosaicMode, Point, Tool, extend_stroke, snap_line, snap_square,
};
use minimalad_capture::choices::{format_color, parse_color};
use minimalad_capture::effects::Effect;
use minimalad_capture::geometry::{self, Edges, HANDLES};
use minimalad_capture::{
    Bitmap, CaptureError, MonitorArea, PixelRect, ScreenCapture, ToolChoices, UndoHistory, output,
};
use minimalad_core::i18n::t;
use minimalad_core::tf;
use minimalad_toolkit::ui::{Cursor, NodeInfo};
use minimalad_toolkit::window::{Kind, Place as WindowPlace, text_engine};
use minimalad_toolkit::{
    Color, Event, FontFace, Id, MouseButton, Rect, Role, Task, TextStyle, Ui, View, Window, WindowOptions, defer, rect,
};
use windows::Win32::Foundation::{LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::WM_DISPLAYCHANGE;

use crate::annotations::{Annotation, Place, Sources, draw, line_height, opaque, render, text_style};
use crate::services::Services;
use crate::text_area::{Look, TextArea};
use crate::toolbar::{self, Command};
use crate::{CaptureKind, saving};

/// Dims whatever is on the screen, so it does not depend on the theme. The same goes for the labels on the picture.
const DIM: Color = Color(0x800A_1428);
const BUBBLE: Color = Color(0xF213_2037);
const BUBBLE_QUIET: Color = Color::rgb(0xCBD9ED);
const LINE: Color = Color::rgb(0x3285FF);
const HANDLE: f64 = 11.0;
const EDGE: f64 = 6.0;
const SMALLEST: i32 = 3;
const LENS_PIXELS: i32 = 15;
const LENS_ZOOM: f32 = 9.0;

/// Why the overlay closed.
#[derive(Clone, Debug)]
pub enum Outcome {
    Done,
    /// Scroll this area of the screen.
    Scroll(PixelRect, MonitorArea),
    /// Recognize text in this picture.
    Recognize(Bitmap),
    /// Keep this picture at this place on the screen.
    Pin(Bitmap, PixelRect),
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Drag {
    None,
    Select,
    Move,
    Resize(Edges),
    Draw,
}

struct TextBox {
    area: TextArea,
    /// Top left corner of the text.
    at: Point,
}

pub struct Overlay {
    this: Weak<RefCell<Overlay>>,
    window: Option<Window>,
    services: Services,
    shot: ScreenCapture,
    sources: Sources,
    windows: Vec<PixelRect>,
    kind: CaptureKind,

    selection: PixelRect,
    /// The selection is only a proposal: dragging inside starts a new one instead of moving it.
    suggested: bool,
    /// The window below the pointer while nothing is selected.
    hovered: Option<PixelRect>,
    drag: Drag,
    drag_start: Point,
    drag_selection: PixelRect,

    choices: ToolChoices,
    tool: Option<Tool>,
    /// Picked from the screen for this screenshot only.
    picked: BTreeMap<&'static str, Rgb>,
    extra: Option<Rgb>,
    /// The pixel whose color was just copied.
    copied: Option<(i32, i32)>,
    history: UndoHistory<Annotation>,
    points: Vec<Point>,
    polyline: bool,
    text: Option<TextBox>,

    error: Option<String>,
    work: Task<Result<(), String>>,
    outcome: Outcome,
    finish: Option<Box<dyn FnOnce(Outcome)>>,
}

fn empty() -> PixelRect {
    PixelRect::new(0, 0, 0, 0)
}

fn shift() -> bool {
    // SAFETY: reads the keyboard state of this thread.
    unsafe { GetKeyState(VK_SHIFT.0.into()) < 0 }
}

impl Overlay {
    /// Shows a screenshot. `finish` runs once the overlay is gone.
    pub fn show(
        services: Services,
        shot: ScreenCapture,
        kind: CaptureKind,
        active_window: Option<PixelRect>,
        finish: impl FnOnce(Outcome) + 'static,
    ) -> Result<Window, CaptureError> {
        let sources = Sources::new(shot.image.clone())?;
        let all = shot.image.bounds();
        let inside = |r: PixelRect| shot.from_screen(r).intersect(all);
        let windows = (services.windows)().iter().map(|w| inside(w.bounds)).filter(|r| !r.is_empty()).collect();
        let cursor = (services.cursor)();
        let selection = match kind {
            CaptureKind::FullScreen => {
                shot.monitor_at((cursor.0 - shot.bounds.x) as f64, (cursor.1 - shot.bounds.y) as f64).bounds
            }
            CaptureKind::Window => active_window.map(inside).filter(|r| !r.is_empty()).unwrap_or(empty()),
            CaptureKind::Area | CaptureKind::Scrolling => empty(),
        };
        let choices = services.settings.tool_choices();
        // A color from an earlier screenshot that is not in the palette stays available.
        let extra = choices.colors.values().filter_map(|c| parse_color(c)).find(|c| !annotation::PALETTE.contains(c));
        let bounds = shot.bounds;
        let view = Rc::new_cyclic(|this: &Weak<RefCell<Overlay>>| {
            RefCell::new(Overlay {
                this: this.clone(),
                window: None,
                services,
                shot,
                sources,
                windows,
                kind,
                selection,
                suggested: true,
                hovered: None,
                drag: Drag::None,
                drag_start: Point::default(),
                drag_selection: empty(),
                choices,
                tool: None,
                picked: BTreeMap::new(),
                extra,
                copied: None,
                history: UndoHistory::new(),
                points: Vec::new(),
                polyline: false,
                text: None,
                error: None,
                work: Task::default(),
                outcome: Outcome::Done,
                finish: Some(Box::new(finish)),
            })
        });
        let options = WindowOptions {
            title: t("ShotTitle").to_string(),
            kind: Kind::Overlay,
            place: WindowPlace::Exact(RECT {
                left: bounds.x,
                top: bounds.y,
                right: bounds.right(),
                bottom: bounds.bottom(),
            }),
            topmost: true,
            show: false,
            ..WindowOptions::default()
        };
        let window = Window::open(view.borrow().services.window(options), view.clone())?;
        view.borrow_mut().window = Some(window.clone());
        window.show();
        Ok(window)
    }

    // --- Places -----------------------------------------------------------------------------------------------

    fn monitor(&self) -> MonitorArea {
        let s = self.selection;
        self.shot.monitor_at(f64::from(s.right() - 1), f64::from(s.bottom() - 1))
    }

    fn edges_at(&self, p: Point) -> Option<Edges> {
        let (s, reach) = (self.selection, EDGE * self.monitor().scale);
        let near = |a: f64, b: i32| (a - f64::from(b)).abs() <= reach;
        let within = |a: f64, from: i32, to: i32| a >= f64::from(from) - reach && a <= f64::from(to) + reach;
        if s.is_empty() || !within(p.x, s.x, s.right()) || !within(p.y, s.y, s.bottom()) {
            return None;
        }
        let (right, bottom) = (near(p.x, s.right()), near(p.y, s.bottom()));
        let edges = Edges { left: !right && near(p.x, s.x), right, top: !bottom && near(p.y, s.y), bottom };
        (edges != Edges::default()).then_some(edges)
    }

    fn window_at(&self, p: Point) -> Option<PixelRect> {
        self.windows.iter().find(|w| w.contains(p.x, p.y)).copied()
    }

    fn contains(&self, p: Point) -> bool {
        self.selection.contains(p.x, p.y)
    }

    // --- Tool options -----------------------------------------------------------------------------------------

    fn mosaic(&self) -> MosaicMode {
        self.choices.mosaic_kind.and_then(|k| MosaicMode::ALL.get(k as usize)).copied().unwrap_or_default()
    }

    fn strength(&self) -> usize {
        self.choices.mosaic_strength.map_or(1, |s| s as usize)
    }

    fn size(&self, tool: Tool) -> usize {
        self.choices.sizes.get(tool.name()).map_or(DEFAULT_SIZE, |s| *s as usize)
    }

    fn color(&self, tool: Tool) -> Rgb {
        let saved = || self.choices.colors.get(tool.name()).and_then(|c| parse_color(c));
        self.picked.get(tool.name()).copied().or_else(saved).unwrap_or(tool.default_color())
    }

    fn stroke(&self, tool: Tool) -> f64 {
        tool.stroke_width(self.size(tool), self.monitor().scale)
    }

    fn text_size(&self) -> f64 {
        annotation::text_size(self.size(Tool::Text), self.monitor().scale)
    }

    /// Mosaic modes that cover an area instead of following the pointer.
    fn is_mosaic_area(&self) -> bool {
        self.tool == Some(Tool::Mosaic) && self.mosaic() != MosaicMode::Brush
    }

    fn save_choices(&self) {
        self.services.settings.save_tool_choices(&self.choices);
    }

    // --- Annotations ------------------------------------------------------------------------------------------

    fn preview(&self) -> Option<Annotation> {
        let tool = self.tool?;
        let (first, last) = (*self.points.first()?, *self.points.last()?);
        let (width, color) = (self.stroke(tool), self.color(tool));
        Some(match tool {
            Tool::Shape => {
                Annotation::Shape { from: first, to: last, ellipse: self.choices.shape_kind == Some(1), width, color }
            }
            Tool::Line => {
                let arrow = self.choices.line_kind != Some(1);
                Annotation::Line { shape: annotation::line(&self.points, arrow, width), width, color }
            }
            Tool::Pencil => Annotation::Stroke { points: self.points.clone(), width, color: opaque(color) },
            Tool::Marker => {
                let color = Color(opaque(color).0 & 0x00FF_FFFF | u32::from(MARKER_ALPHA) << 24);
                Annotation::Stroke { points: self.points.clone(), width, color }
            }
            Tool::Mosaic => {
                let mode = self.mosaic();
                let block = annotation::mosaic_block(self.strength(), self.shot.max_scale());
                if mode == MosaicMode::Brush {
                    Annotation::MosaicStroke { points: self.points.clone(), width, block }
                } else {
                    let mask = mode.mask(first, last)?;
                    match mode.effect(block, color) {
                        Effect::Solid(color) => Annotation::Cover { mask, color: Color::rgb(color) },
                        effect => Annotation::Mosaic { mask, block, soft: matches!(effect, Effect::SoftBlur { .. }) },
                    }
                }
            }
            Tool::Eraser => Annotation::Erase { points: self.points.clone(), width },
            Tool::Text | Tool::ColorPicker => return None,
        })
    }

    fn extend(&mut self, p: Point) {
        let line = self.tool == Some(Tool::Line);
        if self.tool == Some(Tool::Shape) || line || self.is_mosaic_area() {
            let Some(&from) = self.points.first() else { return };
            let to = match (shift(), line) {
                (false, _) => p,
                (true, true) => snap_line(from, p),
                (true, false) => snap_square(from, p),
            };
            self.points.truncate(1);
            self.points.push(to);
        } else {
            extend_stroke(&mut self.points, p);
        }
    }

    fn finish_polyline(&mut self) {
        self.polyline = false;
        // The last point only follows the pointer and was never clicked.
        self.points.pop();
        if self.points.len() >= 2
            && let Some(line) = self.preview()
        {
            self.history.add(line);
        }
        self.points.clear();
    }

    fn commit_text(&mut self) {
        if let Some(text) = self.text.take() {
            let written = text.area.text().trim_end();
            if !written.is_empty() {
                let (size, color) = (self.text_size(), self.color(Tool::Text));
                self.history.add(Annotation::Text { at: text.at, text: written.into(), size, color });
            }
        }
    }

    fn commit_pending(&mut self) {
        self.commit_text();
        if self.polyline {
            self.finish_polyline();
        }
    }

    /// One step back: text box, line, tool, and at last the overlay.
    fn cancel_step(&mut self) {
        if self.error.take().is_some() || self.text.take().is_some() {
        } else if self.polyline {
            self.polyline = false;
            self.points.clear();
        } else if self.tool.take().is_none() {
            self.close();
        }
    }

    // --- Commands ---------------------------------------------------------------------------------------------

    fn command(&mut self, command: Command) {
        self.error = None;
        // Changes to the open text box apply to it; everything else completes it first.
        let styles_text = self.text.is_some() && matches!(command, Command::Size(_) | Command::Color(_));
        if !styles_text {
            self.commit_pending();
        }
        match command {
            Command::Tool(tool) => {
                self.tool = (self.tool != Some(tool)).then_some(tool);
                self.suggested = false;
                self.copied = None;
            }
            Command::ShapeKind(kind) => self.choices.shape_kind = Some(kind),
            Command::LineKind(kind) => self.choices.line_kind = Some(kind),
            Command::Mosaic(mode) => {
                self.choices.mosaic_kind = MosaicMode::ALL.iter().position(|m| *m == mode).map(|i| i as i32);
            }
            Command::Strength(strength) => self.choices.mosaic_strength = Some(strength as i32),
            Command::Size(size) => {
                if let Some(tool) = self.tool {
                    self.choices.sizes.insert(tool.name().into(), size as i32);
                }
            }
            Command::Color(color) => {
                if let Some(tool) = self.tool {
                    self.picked.remove(tool.name());
                    self.choices.colors.insert(tool.name().into(), format_color(color));
                }
            }
            Command::Undo => {
                self.history.undo();
            }
            Command::Redo => {
                self.history.redo();
            }
            Command::Close => self.close(),
            Command::Scroll => {
                if !self.history.can_undo() {
                    let mut monitor = self.monitor();
                    monitor.bounds = self.shot.to_screen(monitor.bounds);
                    self.outcome = Outcome::Scroll(self.shot.to_screen(self.selection), monitor);
                    self.close();
                }
            }
            Command::Copy | Command::Save | Command::Recognize | Command::Pin => {
                let this = self.this.clone();
                defer(move || {
                    if let Some(this) = this.upgrade() {
                        Self::use_picture(&this, command);
                    }
                });
            }
        }
        if matches!(
            command,
            Command::ShapeKind(_) | Command::LineKind(_) | Command::Mosaic(_) | Command::Strength(_) | Command::Size(_)
        ) || matches!(command, Command::Color(_))
        {
            self.save_choices();
        }
    }

    fn close(&mut self) {
        if let Some(window) = self.window.clone() {
            defer(move || window.close());
        }
    }

    fn fail(this: &Rc<RefCell<Self>>, message: String) {
        let window = {
            let mut me = this.borrow_mut();
            me.error = Some(message);
            me.window.clone()
        };
        if let Some(window) = window {
            if window.is_visible() { window.refresh() } else { window.show() }
        }
    }

    /// Runs outside of the view, because it opens dialogs and closes the window.
    fn use_picture(this: &Rc<RefCell<Self>>, command: Command) {
        let (picture, window, services, place) = {
            let me = this.borrow();
            let Some(window) = me.window.clone().filter(|w| w.is_open() && !me.work.is_running()) else { return };
            let picture = render(&me.sources, me.history.items(), me.selection);
            (picture, window, me.services.clone(), me.shot.to_screen(me.selection))
        };
        let failed = if command == Command::Save { "ShotSaveFailedFmt" } else { "ShotCopyFailedFmt" };
        let picture = match picture {
            Ok(picture) => picture,
            Err(e) => return Self::fail(this, tf!(failed, e.to_string())),
        };
        match command {
            Command::Recognize => this.borrow_mut().outcome = Outcome::Recognize(picture),
            Command::Pin => this.borrow_mut().outcome = Outcome::Pin(picture, place),
            Command::Save => {
                let path = saving::ask(window.hwnd(), &services.settings, &output::IMAGE_FILTERS, "png");
                if let Some(path) = path {
                    Self::work(this, &window, failed, move || output::write(&path, &picture));
                }
                return;
            }
            _ => {
                let owner = window.hwnd().0 as isize;
                Self::work(this, &window, failed, move || (services.copy_image)(owner, &picture));
                return;
            }
        }
        window.close();
    }

    /// The overlay disappears at once. It only comes back when the work fails.
    fn work(
        this: &Rc<RefCell<Self>>,
        window: &Window,
        failed: &'static str,
        work: impl FnOnce() -> Result<(), CaptureError> + Send + 'static,
    ) {
        window.hide();
        this.borrow_mut().work.start(&window.waker(), move || work().map_err(|e| tf!(failed, e.to_string())));
    }

    fn pick_color(&mut self, p: Point, hwnd: isize) {
        let (x, y) = self.pixel(p);
        let Some(color) = self.shot.image.color_at(x, y) else { return };
        if !annotation::PALETTE.contains(&color) {
            self.extra = Some(color);
        }
        // The marker keeps its own color, which is usually light. Not saved: reading a color code should not change
        // the tools of later screenshots.
        for tool in [Tool::Shape, Tool::Line, Tool::Pencil, Tool::Text, Tool::Mosaic] {
            self.picked.insert(tool.name(), color);
        }
        match (self.services.copy_text)(hwnd, &format_color(color)) {
            Ok(()) => self.copied = Some((x, y)),
            Err(e) => self.error = Some(tf!("ShotCopyColorFailedFmt", e.to_string())),
        }
    }

    fn pixel(&self, p: Point) -> (i32, i32) {
        let all = self.shot.image.bounds();
        ((p.x.floor() as i32).clamp(0, all.width - 1), (p.y.floor() as i32).clamp(0, all.height - 1))
    }

    // --- Input ------------------------------------------------------------------------------------------------

    fn begin(&mut self, drag: Drag, p: Point) {
        self.drag = drag;
        self.drag_start = p;
        self.drag_selection = self.selection;
    }

    fn mouse_down(&mut self, p: Point, clicks: u32, hwnd: isize) {
        self.error = None;
        if self.text.is_some() {
            self.commit_text();
            return;
        }
        if self.polyline {
            if clicks == 2 {
                self.finish_polyline();
            } else if let Some(last) = self.points.last().copied() {
                self.points.push(last);
            }
            return;
        }
        if self.tool == Some(Tool::ColorPicker) {
            self.pick_color(p, hwnd);
            return;
        }
        let inside = self.contains(p);
        if let Some(edges) = self.edges_at(p) {
            self.begin(Drag::Resize(edges), p);
            return;
        }
        match self.tool {
            None if inside && clicks == 2 => self.command(Command::Copy),
            None => self.begin(if inside && !self.suggested { Drag::Move } else { Drag::Select }, p),
            Some(_) if !inside => {}
            Some(Tool::Text) => {
                let size = self.text_size();
                let at = Point::new(p.x + 3.0, p.y - size * 0.7 + 1.0);
                self.text = Some(TextBox { area: TextArea::default(), at });
            }
            Some(tool) => {
                self.points = vec![p];
                if tool == Tool::Line && self.choices.line_kind == Some(2) {
                    self.points.push(p);
                    self.polyline = true;
                } else {
                    self.begin(Drag::Draw, p);
                }
            }
        }
    }

    fn mouse_moved(&mut self, p: Point) {
        let (dx, dy) = (p.x - self.drag_start.x, p.y - self.drag_start.y);
        let all = self.shot.image.bounds();
        match self.drag {
            Drag::Select => {
                let next = geometry::from_points(self.drag_start.x, self.drag_start.y, p.x, p.y, all);
                // Until it is clear that this is no click, the proposal stays.
                if next.width >= SMALLEST || next.height >= SMALLEST || self.selection != self.drag_selection {
                    self.selection = next;
                }
            }
            Drag::Move => self.selection = geometry::move_by(self.drag_selection, dx, dy, all),
            Drag::Resize(edges) => self.selection = geometry::resize(self.drag_selection, edges, dx, dy, all),
            Drag::Draw => self.extend(p),
            Drag::None if self.polyline => {
                if let [.., from, last] = &mut self.points[..] {
                    *last = if shift() { snap_line(*from, p) } else { p };
                }
            }
            Drag::None => {}
        }
    }

    fn mouse_up(&mut self, p: Point) {
        self.mouse_moved(p);
        let finished = std::mem::replace(&mut self.drag, Drag::None);
        match finished {
            Drag::None => {}
            Drag::Draw => {
                let needs_extent = matches!(self.tool, Some(Tool::Shape | Tool::Line));
                let long = match self.points[..] {
                    [first, .., last] => (last.x - first.x).hypot(last.y - first.y) >= 2.0,
                    _ => false,
                };
                if let Some(item) = self.preview().filter(|_| long || !needs_extent) {
                    self.history.add(item);
                }
                self.points.clear();
            }
            _ => {
                let clicked = finished == Drag::Select && self.selection == self.drag_selection;
                if clicked
                    && self.drag_selection.is_empty()
                    && let Some(window) = self.window_at(p)
                {
                    self.selection = window;
                    self.suggested = false;
                } else if self.selection.width < SMALLEST || self.selection.height < SMALLEST {
                    // An accidental click keeps the selection that was there before.
                    self.selection = self.drag_selection;
                } else if self.selection != self.drag_selection {
                    self.suggested = false;
                }
                if self.kind == CaptureKind::Scrolling && finished == Drag::Select && !self.selection.is_empty() {
                    self.command(Command::Scroll);
                }
            }
        }
    }

    fn keys(&mut self, ui: &mut Ui<'_>) {
        if self.drag != Drag::None {
            return;
        }
        if ui.take_key(|k| k.is(VK_ESCAPE)) {
            self.cancel_step();
            return;
        }
        if self.text.is_some() {
            return;
        }
        if ui.take_key(|k| k.ctrl('A')) {
            let (x, y) = (self.services.cursor)();
            let (x, y) = (f64::from(x - self.shot.bounds.x), f64::from(y - self.shot.bounds.y));
            self.selection = self.shot.monitor_at(x, y).bounds;
            self.suggested = false;
            return;
        }
        if self.selection.is_empty() {
            return;
        }
        let on_button = ui.focus().is_some_and(|f| f != Id::new("surface"));
        if !on_button && ui.take_key(|k| k.plain(VK_RETURN)) {
            if self.polyline { self.finish_polyline() } else { self.command(Command::Copy) }
        } else if ui.take_key(|k| k.ctrl('C')) {
            self.command(Command::Copy);
        } else if ui.take_key(|k| k.ctrl('S')) {
            self.command(Command::Save);
        } else if ui.take_key(|k| k.ctrl('T')) {
            self.command(Command::Recognize);
        } else if ui.take_key(|k| k.ctrl('Y') || (k.ctrl('Z') && k.shift)) {
            self.command(Command::Redo);
        } else if ui.take_key(|k| k.ctrl('Z')) {
            self.command(Command::Undo);
        } else if !on_button && let Event::Key(key) = *ui.event() {
            // Arrow keys move the selection, with Shift its lower right corner. Ctrl makes bigger steps.
            let step = if key.ctrl { 10.0 } else { 1.0 };
            let (dx, dy) = match VIRTUAL_KEY(key.code) {
                VK_LEFT => (-step, 0.0),
                VK_RIGHT => (step, 0.0),
                VK_UP => (0.0, -step),
                VK_DOWN => (0.0, step),
                _ => return,
            };
            ui.take_event();
            let all = self.shot.image.bounds();
            let corner = Edges { left: false, top: false, right: true, bottom: true };
            let next = if key.shift {
                geometry::resize(self.selection, corner, dx, dy, all)
            } else {
                geometry::move_by(self.selection, dx, dy, all)
            };
            if next.width >= SMALLEST && next.height >= SMALLEST {
                self.selection = next;
                self.suggested = false;
            }
        }
    }

    // --- Drawing ----------------------------------------------------------------------------------------------

    fn bars(&self, scale: f32) -> Option<Bars> {
        if self.selection.is_empty() || !matches!(self.drag, Drag::None | Drag::Draw) {
            return None;
        }
        let tool = self.tool;
        let state = toolbar::State {
            tool,
            can_undo: self.history.can_undo(),
            can_redo: self.history.can_redo(),
            shape_kind: self.choices.shape_kind.unwrap_or(0),
            line_kind: self.choices.line_kind.unwrap_or(0),
            mosaic: self.mosaic(),
            strength: self.strength(),
            size: tool.map_or(DEFAULT_SIZE, |t| self.size(t)),
            color: tool.map_or((0, 0, 0), |t| self.color(t)),
            extra: self.extra,
        };
        let monitor = self.monitor();
        let area = monitor.bounds;
        let (bar, options) = toolbar::sizes(&state);
        let mut k = monitor.scale;
        let widest = f64::from(bar.w.max(options.w)) * k;
        if widest > f64::from(area.width) {
            // Both rows get smaller together on narrow screens with a high scale.
            k *= f64::from(area.width) / widest;
        }
        let gap = 8.0 * monitor.scale;
        let size = |s: minimalad_toolkit::Size| (f64::from(s.w) * k, f64::from(s.h) * k);
        let ((w, h), (ow, oh)) = (size(bar), size(options));
        let (left, top) = (f64::from(area.x), f64::from(area.y));
        let fit = |x: f64, y: f64, w: f64, h: f64| {
            let (right, bottom) = (f64::from(area.right()) - w, f64::from(area.bottom()) - h);
            (x.round().min(right.floor()).max(left), y.round().min(bottom.floor()).max(top))
        };
        let (x, y) = geometry::place_toolbar(self.selection, w, h, gap, area);
        let (x, y) = fit(x, y, w, h);
        let gap = 4.0 * monitor.scale;
        let below = y + h + gap;
        let above = y - gap - oh;
        let is_above_selection = y + h <= f64::from(self.selection.y);
        let fits_below = !is_above_selection && below + oh <= f64::from(area.bottom());
        let (ox, oy) = fit(x, if fits_below || above < top { below } else { above }, ow, oh);
        let unit = |v: f64| (v / f64::from(scale)) as f32;
        Some(Bars {
            state,
            k: unit(k),
            bar: rect(unit(x), unit(y), unit(w), unit(h)),
            options: rect(unit(ox), unit(oy), unit(ow), unit(oh)),
        })
    }

    fn hint(&self, ui: &mut Ui<'_>, k: f32, monitor: Rect) {
        let key = if self.kind == CaptureKind::Scrolling { "CapScrollHint" } else { "CapDragHint" };
        let (text, cancel) = (t(key), t("ShotSettingsCancel"));
        let (body, small) = (TextStyle::size(13.0 * k), TextStyle::size(12.0 * k));
        let widths =
            [ui.measure(text, &body, 0.0).w, ui.measure("Esc", &small, 0.0).w, ui.measure(cancel, &body, 0.0).w];
        let width = 14.0 * k
            + 16.0 * k
            + 10.0 * k
            + widths[0]
            + 14.0 * k
            + widths[1]
            + 12.0 * k
            + 6.0 * k
            + widths[2]
            + 14.0 * k;
        let height = 38.0 * k;
        let area = rect(monitor.x + (monitor.w - width) / 2.0, monitor.y + 24.0 * k, width, height).snapped(ui.scale);
        ui.scene.rounded(area, height / 2.0, BUBBLE, None);
        let mut rest = area.inset_xy(14.0 * k, 0.0);
        let icon = rest.cut_left(16.0 * k);
        crate::symbols::AREA.draw(ui.scene, icon.centered(20.0 * k, 20.0 * k), Color::rgb(0x83B9FF));
        rest.cut_left(10.0 * k);
        ui.label(rest.cut_left(widths[0]).outset(0.5), text, body, Color::WHITE);
        rest.cut_left(14.0 * k);
        let key = rest.cut_left(widths[1] + 12.0 * k);
        ui.scene.rounded(key.centered(key.w, 20.0 * k), 4.0 * k, Color::WHITE.fade(0.14), None);
        ui.label(key, "Esc", small.center(), Color::WHITE);
        rest.cut_left(6.0 * k);
        ui.label(rest.outset(0.5), cancel, body, BUBBLE_QUIET);
    }

    fn show_error(&self, ui: &mut Ui<'_>, k: f32, monitor: Rect, text: &str) {
        let style = TextStyle::size(13.0 * k).wrapped();
        let most = (monitor.w - 80.0 * k).min(560.0 * k);
        let size = ui.measure(text, &style, most - 58.0 * k);
        let (w, h) = (size.w + 58.0 * k, size.h + 24.0 * k);
        let area = rect(monitor.x + (monitor.w - w) / 2.0, monitor.y + 24.0 * k, w, h).snapped(ui.scale);
        let c = ui.colors;
        ui.scene.shadow(area, 10.0 * k, 8.0 * k, Color::BLACK.fade(0.3));
        ui.scene.rounded(area, 10.0 * k, c.popup, Some((1.0, c.danger_text)));
        let mut rest = area.inset_xy(14.0 * k, 12.0 * k);
        let icon = rest.cut_left(26.0 * k);
        ui.icon(rect(icon.x, icon.y, 18.0 * k, 18.0 * k), minimalad_toolkit::icons::ERROR, 16.0 * k, c.danger_text);
        ui.paragraph(rect(rest.x, rest.y, rest.w + 4.0 * k, rest.h), text, style, c.text);
    }

    fn size_label(&self, ui: &mut Ui<'_>, k: f32, monitor: Rect, selection: Rect, bars: Option<&Bars>) {
        let text = format!("{} × {} px", self.selection.width, self.selection.height);
        let style = TextStyle::size(12.0 * k).weight(600);
        let (w, h) = (ui.measure(&text, &style, 0.0).w + 18.0 * k, 25.0 * k);
        let gap = 8.0 * k;
        let x = selection.x.min(ui.size.w - w).max(0.0);
        let above = selection.y - h - gap;
        let covered = bars.is_some_and(|b| b.bar.outset(gap).intersects(&rect(x, above, w, h)));
        let y = if above >= monitor.y && !covered { above } else { selection.y + gap };
        let area = rect(x, y, w, h).snapped(ui.scale);
        ui.scene.rounded(area, 6.0 * k, BUBBLE, None);
        ui.label(area, text, style.center(), Color::WHITE);
    }

    fn lens(&self, ui: &mut Ui<'_>, mouse: Point) {
        let (x, y) = self.pixel(mouse);
        let Some(color) = self.shot.image.color_at(x, y) else { return };
        let monitor = self.shot.monitor_at(f64::from(x), f64::from(y));
        let place = self.place(ui.scale);
        let k = monitor.scale as f32 / ui.scale;
        let bounds = place.rect(monitor.bounds);
        let (view, padding) = (LENS_PIXELS as f32 * LENS_ZOOM * k, 8.0 * k);
        let (w, h) = (view + 2.0 * padding, view + 2.0 * padding + 46.0 * k);
        let (at, gap) = (place.point(mouse), 18.0 * k);
        let left = if at.x + gap + w <= bounds.right() { at.x + gap } else { at.x - gap - w };
        let top = if at.y + gap + h <= bounds.bottom() { at.y + gap } else { at.y - gap - h };
        let card = rect(left, top, w, h).snapped(ui.scale);
        ui.scene.rounded(card, 10.0 * k, Color::rgb(0x132037), Some((1.0, Color::rgb(0x657994))));
        let glass = rect(card.x + padding, card.y + padding, view, view).snapped(ui.scale);
        ui.scene.fill(glass, Color::BLACK);
        // Only the part that exists, at its place in the glass.
        let half = LENS_PIXELS / 2;
        let wanted = PixelRect::new(x - half, y - half, LENS_PIXELS, LENS_PIXELS);
        let part = wanted.intersect(self.shot.image.bounds());
        let zoom = glass.w / LENS_PIXELS as f32;
        let shown = rect(
            glass.x + (part.x - wanted.x) as f32 * zoom,
            glass.y + (part.y - wanted.y) as f32 * zoom,
            part.width as f32 * zoom,
            part.height as f32 * zoom,
        );
        let source = rect(part.x as f32, part.y as f32, part.width as f32, part.height as f32);
        ui.scene.picture(shown, &self.sources.picture, source, false, 1.0);
        let middle = glass.centered(zoom + 2.0 * k, zoom + 2.0 * k);
        ui.scene.rounded(middle.outset(k), 0.0, Color::TRANSPARENT, Some((k, Color::BLACK)));
        ui.scene.rounded(middle, 0.0, Color::TRANSPARENT, Some((k, Color::WHITE)));

        let mut text = rect(glass.x, glass.bottom() + 5.0 * k, glass.w, 20.0 * k);
        let detail = text.offset(0.0, 21.0 * k);
        let swatch = text.cut_left(22.0 * k);
        let swatch = rect(swatch.x, swatch.y + 2.0 * k, 16.0 * k, 16.0 * k);
        ui.scene.rounded(swatch, 4.0 * k, opaque(color), Some((1.0, Color::WHITE)));
        let code = TextStyle::size(15.0 * k).face(FontFace::Mono);
        ui.scene.text(text, format_color(color), code, Color::WHITE);
        let small = TextStyle::size(12.0 * k);
        if self.copied == Some((x, y)) {
            ui.label(detail, t("ShotColorCopied"), small, Color::rgb(0x7FE3A5));
        } else {
            ui.scene.text(detail, format!("RGB {}, {}, {}", color.0, color.1, color.2), small, BUBBLE_QUIET);
        }
    }

    fn place(&self, scale: f32) -> Place {
        Place { origin: (0.0, 0.0), scale: scale.into() }
    }

    fn pointer(&self, ui: &mut Ui<'_>, p: Point) {
        if self.tool == Some(Tool::ColorPicker) {
            ui.set_cursor(Cursor::Cross);
            self.lens(ui, p);
            return;
        }
        let edges = match self.drag {
            Drag::Resize(edges) => Some(edges),
            Drag::None if !self.polyline => self.edges_at(p),
            _ => None,
        };
        let inside = self.drag == Drag::Draw || self.contains(p);
        if let Some(e) = edges {
            ui.set_cursor(match (e.left || e.right, e.top || e.bottom) {
                (true, false) => Cursor::SizeWe,
                (false, _) => Cursor::SizeNs,
                _ if e.left == e.top => Cursor::SizeNwse,
                _ => Cursor::SizeNesw,
            });
            return;
        }
        let Some(tool) = self.tool else {
            let moves = self.drag == Drag::Move || (inside && !self.suggested && self.drag == Drag::None);
            ui.set_cursor(if moves { Cursor::Move } else { Cursor::Cross });
            return;
        };
        let brush = matches!(tool, Tool::Line | Tool::Pencil | Tool::Marker | Tool::Mosaic | Tool::Eraser);
        if !inside {
            ui.set_cursor(Cursor::Arrow);
        } else if tool == Tool::Text {
            ui.set_cursor(Cursor::Text);
        } else if !brush || self.is_mosaic_area() {
            ui.set_cursor(Cursor::Cross);
        } else {
            ui.set_cursor(Cursor::Hidden);
            let (place, unit) = (self.place(ui.scale), self.monitor().scale);
            let size = place.length(self.stroke(tool).max(6.0 * unit));
            let at = place.point(p);
            let circle = rect(at.x - size / 2.0, at.y - size / 2.0, size, size);
            if matches!(tool, Tool::Mosaic | Tool::Eraser) {
                let line = place.length(1.5 * unit);
                ui.scene.ellipse(circle, Color::TRANSPARENT, Some((line, LINE)));
            } else {
                let fade = if tool == Tool::Marker { 0.5 } else { 1.0 };
                ui.scene.ellipse(circle, opaque(self.color(tool)).fade(fade), None);
            }
        }
    }

    /// Returns whether the pointer is over the box.
    fn text_box(&mut self, ui: &mut Ui<'_>) -> bool {
        let (size, color, place) = (self.text_size(), opaque(self.color(Tool::Text)), self.place(ui.scale));
        let Some(text) = &mut self.text else { return false };
        let engine = text_engine();
        let style = text_style(&engine, place.length(size));
        let look =
            Look { style, color, selection: LINE.fade(0.4), line_height: line_height(&engine, &style), wrap: false };
        text.area.layout(&engine, 0.0, &look);
        let needs = text.area.size(&engine, &look);
        let at = place.point(text.at);
        let area = rect(at.x, at.y, needs.w.max(style.size * 2.0) + 4.0, needs.h);
        let frame = area.outset(3.0);
        ui.scene.rounded(frame, 2.0, Color::TRANSPARENT, Some((1.0, LINE)));
        ui.set_focus("annotation");
        text.area.ui(ui, Id::new("annotation"), area, t("ShotText"), &look, false);
        ui.is_hovered(frame)
    }
}

struct Bars {
    state: toolbar::State,
    k: f32,
    bar: Rect,
    options: Rect,
}

impl Bars {
    fn contains(&self, p: minimalad_toolkit::Point) -> bool {
        self.bar.contains(p) || self.options.contains(p)
    }
}

impl View for Overlay {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        let all = ui.bounds();
        let mouse = ui.track_mouse(all).or(ui.mouse().filter(|_| ui.is_left_down()));
        let scale = ui.scale;
        let pixel =
            |p: minimalad_toolkit::Point| Point::new(f64::from(p.x * scale).round(), f64::from(p.y * scale).round());
        let hwnd = ui.hwnd().0 as isize;
        let surface = Id::new("surface");
        let mut info = NodeInfo::new(Role::Image, t("ShotTitle"));
        info.keyboard_click = false;
        ui.interact(surface, all, info);
        if ui.focus().is_none() && self.text.is_none() {
            ui.set_focus(surface);
        }

        // Input first, so that the picture below shows its result. The bars lie on top and get their clicks later.
        let over_bars = mouse.is_some_and(|m| self.bars(ui.scale).is_some_and(|b| b.contains(m)));
        let over_text = mouse.zip(self.text.as_ref()).is_some_and(|(m, text)| {
            let engine = text_engine();
            let style = text_style(&engine, self.place(ui.scale).length(self.text_size()));
            let look =
                Look { style, color: LINE, selection: LINE, line_height: line_height(&engine, &style), wrap: false };
            let (size, at) = (text.area.size(&engine, &look), self.place(ui.scale).point(text.at));
            rect(at.x, at.y, size.w.max(style.size * 2.0) + 4.0, size.h).outset(3.0).contains(m)
        });
        if self.drag == Drag::Draw {
            let trail: Vec<_> = ui.mouse_trail().iter().copied().map(pixel).collect();
            trail.into_iter().for_each(|p| self.extend(p));
        }
        match (ui.event().clone(), mouse.map(pixel)) {
            (Event::MouseDown { button: MouseButton::Left, clicks }, Some(p)) if !over_bars && !over_text => {
                self.mouse_down(p, clicks, hwnd);
            }
            // When the button comes up: this can close the overlay, and the program below must not get the rest of a click.
            (Event::MouseUp { button: MouseButton::Right }, _) if self.drag == Drag::None && !over_bars => {
                if self.polyline { self.finish_polyline() } else { self.cancel_step() }
            }
            (Event::MouseUp { button: MouseButton::Left }, Some(p)) => {
                self.mouse_up(p);
                ui.set_focus(surface);
            }
            (Event::None, Some(p)) => self.mouse_moved(p),
            _ => {}
        }
        if self.drag != Drag::None && !ui.is_left_down() {
            // Another program took the mouse.
            self.drag = Drag::None;
            self.points.clear();
        }
        self.keys(ui);
        self.hovered = (self.selection.is_empty() && matches!(self.drag, Drag::None | Drag::Select))
            .then(|| mouse.map(pixel))
            .flatten()
            .and_then(|p| self.window_at(p));

        // The picture, dimmed around the area.
        let place = self.place(ui.scale);
        let picture = self.sources.picture.clone();
        let whole = rect(0.0, 0.0, picture.width as f32, picture.height as f32);
        ui.scene.picture(place.rect(self.shot.image.bounds()), &picture, whole, false, 1.0);
        let selection = place.rect(self.selection);
        let preview = if self.drag == Drag::Draw || self.polyline { self.preview() } else { None };
        if !self.selection.is_empty() {
            ui.scene.push_clip(selection, 0.0);
            draw(ui.scene, &self.sources, place, self.history.items(), preview.as_ref());
            ui.scene.pop_clip();
        }
        let bright = if self.selection.is_empty() { self.hovered.map(|r| place.rect(r)) } else { Some(selection) };
        match bright {
            Some(b) => {
                ui.scene.fill(rect(0.0, 0.0, all.w, b.y), DIM);
                ui.scene.fill(rect(0.0, b.y, b.x, b.h), DIM);
                ui.scene.fill(rect(b.right(), b.y, all.w - b.right(), b.h), DIM);
                ui.scene.fill(rect(0.0, b.bottom(), all.w, all.h - b.bottom()), DIM);
            }
            None => ui.scene.fill(all, DIM),
        }

        let cursor = mouse.map_or(Point::default(), pixel);
        let near = if self.selection.is_empty() { self.shot.monitor_at(cursor.x, cursor.y) } else { self.monitor() };
        let (k, monitor) = (near.scale as f32 / ui.scale, place.rect(near.bounds));
        let bars = self.bars(ui.scale);
        if let Some(b) = bright {
            // Outside of the area, so that it never covers the picture.
            ui.scene.rounded(b.outset(2.0 * k), 0.0, Color::TRANSPARENT, Some((2.0 * k, LINE)));
        }
        if !self.selection.is_empty() {
            let size = place.length(HANDLE * near.scale);
            for handle in HANDLES {
                let (x, y) = geometry::handle_position(self.selection, handle);
                let at = place.point(Point::new(x, y));
                let dot = rect(at.x - size / 2.0, at.y - size / 2.0, size, size);
                ui.scene.ellipse(dot, Color::WHITE, Some((1.5 * k, LINE)));
            }
            self.size_label(ui, k, monitor, selection, bars.as_ref());
        }
        if let Some(error) = &self.error {
            self.show_error(ui, k, monitor, error);
        } else if self.selection.is_empty() && self.drag == Drag::None {
            self.hint(ui, k, monitor);
        }

        ui.set_cursor(Cursor::Cross);
        let over_text = self.text_box(ui) || over_text;
        if let (Some(m), false, false) = (mouse, over_bars, over_text) {
            self.pointer(ui, pixel(m));
        }
        if let Some(bars) = bars
            && let Some(command) = toolbar::show(ui, bars.bar, bars.options, bars.k, &bars.state)
        {
            self.command(command);
        }
    }

    fn wake(&mut self) {
        match self.work.poll() {
            Some(Ok(())) => self.close(),
            Some(Err(message)) => {
                let this = self.this.clone();
                defer(move || {
                    if let Some(this) = this.upgrade() {
                        Self::fail(&this, message);
                    }
                });
            }
            None => {}
        }
    }

    fn destroyed(&mut self) {
        if let Some(finish) = self.finish.take() {
            let outcome = std::mem::replace(&mut self.outcome, Outcome::Done);
            defer(move || finish(outcome));
        }
    }

    fn message(&mut self, _: &Window, message: u32, _: WPARAM, _: LPARAM) -> Option<LRESULT> {
        if message == WM_DISPLAYCHANGE {
            // The picture does not match the screens any more.
            self.close();
        }
        None
    }
}
