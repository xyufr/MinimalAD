//! The two bars below the selection: tools and actions, and the options of the chosen tool.

use minimalad_capture::annotation::{Color as Rgb, MosaicMode, PALETTE, Tool};
use minimalad_capture::choices::format_color;
use minimalad_core::i18n::t;
use minimalad_toolkit::ui::{Cursor, NodeInfo};
use minimalad_toolkit::{Color, Id, Rect, Role, Size, Ui, rect};

use crate::annotations::opaque;
use crate::symbols::{self, Symbol};

const BUTTON: f32 = 30.0;
const GAP: f32 = 2.0;
const PADDING: f32 = 4.0;
const SEPARATOR: f32 = 9.0;
const SWATCH: f32 = 24.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Command {
    Tool(Tool),
    Recognize,
    Scroll,
    Undo,
    Redo,
    Close,
    Pin,
    Save,
    Copy,
    ShapeKind(i32),
    LineKind(i32),
    Mosaic(MosaicMode),
    Strength(usize),
    Size(usize),
    Color(Rgb),
}

/// What the bars show. Made for each frame.
pub struct State {
    pub tool: Option<Tool>,
    pub can_undo: bool,
    pub can_redo: bool,
    pub shape_kind: i32,
    pub line_kind: i32,
    pub mosaic: MosaicMode,
    pub strength: usize,
    pub size: usize,
    pub color: Rgb,
    /// From the picker, after the fixed colors.
    pub extra: Option<Rgb>,
}

enum Item {
    Button(Command, Symbol, &'static str),
    Dot(usize, &'static str),
    Color(Rgb),
    Separator,
}

impl Item {
    fn width(&self) -> f32 {
        match self {
            Item::Button(..) => BUTTON,
            Item::Dot(..) | Item::Color(_) => SWATCH,
            Item::Separator => SEPARATOR,
        }
    }
}

fn tools() -> Vec<Item> {
    use Command::*;
    let tool = |tool, symbol, key| Item::Button(Tool(tool), symbol, key);
    vec![
        tool(self::Tool::Shape, symbols::SHAPE, "ShotShape"),
        tool(self::Tool::Line, symbols::LINE, "ShotLine"),
        tool(self::Tool::Pencil, symbols::PENCIL, "ShotPencil"),
        tool(self::Tool::Marker, symbols::MARKER, "ShotMarker"),
        tool(self::Tool::Mosaic, symbols::MOSAIC, "ShotMosaic"),
        tool(self::Tool::Text, symbols::TEXT, "ShotText"),
        tool(self::Tool::Eraser, symbols::ERASER, "ShotEraser"),
        tool(self::Tool::ColorPicker, symbols::PICKER, "ShotPicker"),
        Item::Separator,
        Item::Button(Recognize, symbols::READ_TEXT, "ShotOcrHint"),
        Item::Button(Scroll, symbols::SCROLL, "ShotScrollHint"),
        Item::Separator,
        Item::Button(Undo, symbols::UNDO, "ShotUndo"),
        Item::Button(Redo, symbols::REDO, "ShotRedo"),
        Item::Separator,
        Item::Button(Close, symbols::CLOSE, "ShotCloseHint"),
        Item::Button(Pin, symbols::PIN, "ShotPin"),
        Item::Button(Save, symbols::SAVE, "ShotSaveHint"),
        Item::Button(Copy, symbols::COPY, "ShotCopyHint"),
    ]
}

fn options(state: &State) -> Vec<Item> {
    use Command::*;
    let mut items = Vec::new();
    let Some(tool) = state.tool.filter(|t| *t != self::Tool::ColorPicker) else { return items };
    let mosaic = tool == self::Tool::Mosaic;
    match tool {
        self::Tool::Shape => items.extend([
            Item::Button(ShapeKind(0), symbols::RECTANGLE, "ShotRectangle"),
            Item::Button(ShapeKind(1), symbols::ELLIPSE, "ShotEllipse"),
        ]),
        self::Tool::Line => items.extend([
            Item::Button(LineKind(0), symbols::ARROW, "ShotArrow"),
            Item::Button(LineKind(1), symbols::STRAIGHT, "ShotStraight"),
            Item::Button(LineKind(2), symbols::LINE, "ShotPolyline"),
        ]),
        self::Tool::Mosaic => {
            let kinds = [
                (symbols::PENCIL, "ShotMosaicBrush"),
                (symbols::MOSAIC, "ShotMosaicRect"),
                (symbols::MOSAIC_ELLIPSE, "ShotMosaicEllipse"),
                (symbols::BLACKOUT, "ShotBlackout"),
                (symbols::BLUR, "ShotBlur"),
                (symbols::SOLID_RECTANGLE, "ShotSolidRect"),
                (symbols::SOLID_ELLIPSE, "ShotSolidEllipse"),
            ];
            let kinds = MosaicMode::ALL.into_iter().zip(kinds);
            items.extend(kinds.map(|(mode, (symbol, key))| Item::Button(Mosaic(mode), symbol, key)));
            if !state.mosaic.is_opaque() {
                items.extend([
                    Item::Separator,
                    Item::Button(Strength(0), symbols::FINE, "ShotMosaicFine"),
                    Item::Button(Strength(1), symbols::MEDIUM, "ShotMosaicMedium"),
                    Item::Button(Strength(2), symbols::COARSE, "ShotMosaicCoarse"),
                ]);
            }
        }
        _ => {}
    }
    if !mosaic || state.mosaic == MosaicMode::Brush {
        if !items.is_empty() {
            items.push(Item::Separator);
        }
        items.extend(
            ["ShotSizeSmall", "ShotSizeMedium", "ShotSizeLarge"].into_iter().enumerate().map(|(i, k)| Item::Dot(i, k)),
        );
    }
    if if mosaic { state.mosaic.is_solid() } else { tool != self::Tool::Eraser } {
        items.push(Item::Separator);
        items.extend(PALETTE.into_iter().chain(state.extra).map(Item::Color));
    }
    items
}

fn size_of(items: &[Item]) -> Size {
    if items.is_empty() {
        return Size::default();
    }
    let content: f32 = items.iter().map(|i| i.width() + GAP).sum::<f32>() - GAP;
    Size { w: content + 2.0 * PADDING, h: BUTTON + 2.0 * PADDING }
}

/// Sizes before scaling. The second one is empty when the tool has no options.
pub fn sizes(state: &State) -> (Size, Size) {
    (size_of(&tools()), size_of(&options(state)))
}

fn is_enabled(command: Command, state: &State) -> bool {
    match command {
        Command::Undo => state.can_undo,
        Command::Redo => state.can_redo,
        // The live content is captured again, so annotations would be lost.
        Command::Scroll => !state.can_undo,
        _ => true,
    }
}

fn is_chosen(command: Command, state: &State) -> bool {
    match command {
        Command::Tool(tool) => state.tool == Some(tool),
        Command::ShapeKind(kind) => state.shape_kind == kind,
        Command::LineKind(kind) => state.line_kind == kind,
        Command::Mosaic(mode) => state.mosaic == mode,
        Command::Strength(strength) => state.strength == strength,
        Command::Size(size) => state.size == size,
        Command::Color(color) => state.color == color,
        _ => false,
    }
}

/// `k` is the size of the bars relative to normal ones. Returns what was clicked.
pub fn show(ui: &mut Ui<'_>, bar: Rect, options_bar: Rect, k: f32, state: &State) -> Option<Command> {
    let clicked = show_bar(ui, "tools", bar, k, &tools(), state);
    clicked.or(show_bar(ui, "options", options_bar, k, &options(state), state))
}

fn show_bar(ui: &mut Ui<'_>, name: &str, bar: Rect, k: f32, items: &[Item], state: &State) -> Option<Command> {
    if items.is_empty() {
        return None;
    }
    let c = ui.colors;
    ui.scene.shadow(bar, 9.0 * k, 6.0 * k, Color::BLACK.fade(0.28));
    ui.scene.rounded(bar, 9.0 * k, c.popup, Some((1.0, c.popup_border)));
    if ui.is_hovered(bar) {
        ui.set_cursor(Cursor::Arrow);
    }
    let mut x = bar.x + PADDING * k;
    let mut clicked = None;
    for (index, item) in items.iter().enumerate() {
        let area = rect(x, bar.y + PADDING * k, item.width() * k, BUTTON * k);
        x += (item.width() + GAP) * k;
        let (command, text) = match item {
            Item::Separator => {
                let line = rect(area.x + area.w / 2.0 - 0.5, area.y + 6.0 * k, 1.0, area.h - 12.0 * k);
                ui.scene.fill(line.snapped(ui.scale), c.popup_border);
                continue;
            }
            Item::Button(command, _, key) => (*command, t(key).to_string()),
            Item::Dot(size, key) => (Command::Size(*size), t(key).to_string()),
            Item::Color(color) => (Command::Color(*color), format_color(*color)),
        };
        let (enabled, chosen) = (is_enabled(command, state), is_chosen(command, state));
        let id = Id::new(name).with(index);
        let mut info = NodeInfo::new(Role::Button, text.as_str()).group(name);
        if !matches!(command, Command::Tool(_)) || chosen {
            info = info.selected(chosen);
        }
        let response = ui.enabled(enabled, |ui| ui.interact(id, area, info));
        ui.tooltip(id, area, text);
        if response.hovered {
            ui.set_cursor(Cursor::Hand);
        }
        if response.clicked {
            clicked = Some(command);
        }
        match item {
            Item::Button(_, symbol, _) => {
                let primary = command == Command::Copy;
                let mut color = if enabled { c.text } else { c.text_muted.fade(0.5) };
                if primary {
                    ui.scene.rounded(area, 6.0 * k, c.accent, None);
                    color = c.on_accent;
                } else if chosen {
                    ui.scene.rounded(area, 6.0 * k, c.selected, None);
                    color = c.selected_text;
                }
                if response.hovered {
                    ui.scene.rounded(area, 6.0 * k, if response.held { c.pressed } else { c.hover }, None);
                }
                symbol.draw(ui.scene, area.centered(19.0 * k, 19.0 * k), color);
            }
            Item::Dot(size, _) => {
                let ring = area.centered(SWATCH * k, SWATCH * k);
                if chosen || response.hovered {
                    let fill = if chosen { c.selected } else { c.hover };
                    ui.scene.rounded(ring, 6.0 * k, fill, None);
                }
                let d = [6.0, 10.0, 16.0][*size] * k;
                ui.scene.ellipse(area.centered(d, d), if chosen { c.selected_text } else { c.text }, None);
            }
            Item::Color(color) => {
                if chosen {
                    ui.scene.ellipse(
                        area.centered(23.0 * k, 23.0 * k),
                        Color::TRANSPARENT,
                        Some((2.0 * k, c.accent_text)),
                    );
                }
                let d = if response.hovered || chosen { 16.0 } else { 15.0 } * k;
                // White and near-black need an edge on their themes.
                ui.scene.ellipse(area.centered(d, d), opaque(*color), Some((1.0, c.text_muted.fade(0.6))));
            }
            Item::Separator => {}
        }
        ui.focus_ring(&response, 6.0 * k);
    }
    clicked
}
