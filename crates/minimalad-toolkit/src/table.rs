//! A table that only builds the rows on screen, so a million rows cost as much as thirty.

use std::collections::BTreeSet;

use minimalad_renderer::{Align, Rect, TextStyle, rect};
use windows::Win32::UI::Input::KeyboardAndMouse::*;

use crate::icons;
use crate::ui::{Cursor, Event, Id, MouseButton, NodeInfo, Role, Ui};
use crate::widgets::BODY;

pub const ROW_HEIGHT: f32 = 34.0;
const HEADER_HEIGHT: f32 = 34.0;

#[derive(Clone, Copy, Debug)]
pub struct Column<'a> {
    pub title: &'a str,
    /// Fixed width in units, or, when negative, the share of what is left over.
    pub width: f32,
    pub min_width: f32,
    pub align: Align,
    pub sortable: bool,
}

impl<'a> Column<'a> {
    pub fn fixed(title: &'a str, width: f32) -> Self {
        Self { title, width, min_width: 40.0, align: Align::Start, sortable: false }
    }
    /// Takes a share of the space that fixed columns leave.
    pub fn share(title: &'a str, share: f32) -> Self {
        Self { title, width: -share, min_width: 90.0, align: Align::Start, sortable: false }
    }
    pub fn min(mut self, width: f32) -> Self {
        self.min_width = width;
        self
    }
    pub fn end(mut self) -> Self {
        self.align = Align::End;
        self
    }
    pub fn sortable(mut self) -> Self {
        self.sortable = true;
        self
    }
}

/// Kept by the view.
#[derive(Clone, Debug, Default)]
pub struct TableState {
    /// The row with the keyboard focus.
    pub current: Option<usize>,
    pub selected: BTreeSet<usize>,
    pub multi_select: bool,
    /// Column and whether the largest comes first.
    pub sort: Option<(usize, bool)>,
    anchor: usize,
    /// Widths the user dragged.
    widths: Vec<Option<f32>>,
    resizing: Option<(usize, f32, f32)>,
}

impl TableState {
    pub fn multi() -> Self {
        Self { multi_select: true, ..Self::default() }
    }

    pub fn sorted_by(mut self, column: usize, descending: bool) -> Self {
        self.sort = Some((column, descending));
        self
    }

    pub fn clear_selection(&mut self) {
        self.selected.clear();
        self.current = None;
    }

    pub fn select(&mut self, row: usize) {
        self.selected = BTreeSet::from([row]);
        self.current = Some(row);
        self.anchor = row;
    }

    fn pick(&mut self, row: usize, ctrl: bool, shift: bool) {
        if self.multi_select && shift {
            let from = self.anchor;
            self.selected = (from.min(row)..=from.max(row)).collect();
            self.current = Some(row);
        } else if self.multi_select && ctrl {
            if !self.selected.remove(&row) {
                self.selected.insert(row);
            }
            self.current = Some(row);
            self.anchor = row;
        } else {
            self.select(row);
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TableResponse {
    pub sort_changed: bool,
    pub selection_changed: bool,
    /// Double click or Enter.
    pub activated: Option<usize>,
    /// Space, for tables with check boxes.
    pub toggled: Option<usize>,
    /// The user asks for a context menu. The row is selected already.
    pub context_menu: Option<usize>,
    /// Right and left arrow, for trees.
    pub expand: Option<usize>,
    pub collapse: Option<usize>,
}

/// Splits `total` between the columns.
fn layout(columns: &[Column<'_>], dragged: &[Option<f32>], total: f32) -> Vec<f32> {
    let mut widths: Vec<f32> = columns
        .iter()
        .enumerate()
        .map(|(i, c)| match dragged.get(i).copied().flatten() {
            Some(width) => width,
            None if c.width >= 0.0 => c.width,
            None => 0.0,
        })
        .collect();
    let flexible = |i: usize| columns[i].width < 0.0 && dragged.get(i).copied().flatten().is_none();
    let shares: f32 = (0..columns.len()).filter(|i| flexible(*i)).map(|i| -columns[i].width).sum();
    let rest = (total - widths.iter().sum::<f32>()).max(0.0);
    for i in (0..columns.len()).filter(|i| flexible(*i)) {
        widths[i] = (rest * -columns[i].width / shares).max(columns[i].min_width);
    }
    // Too narrow a window: shrink the fixed columns down to their minimum before anything is cut off.
    let excess = widths.iter().sum::<f32>() - total;
    if excess > 0.0 {
        let room: f32 = widths.iter().zip(columns).map(|(w, c)| (w - c.min_width).max(0.0)).sum();
        if room > 0.0 {
            let factor = (excess / room).min(1.0);
            for (w, c) in widths.iter_mut().zip(columns) {
                *w -= (*w - c.min_width).max(0.0) * factor;
            }
        }
    }
    widths
}

impl Ui<'_> {
    /// `cell` draws one cell into its rectangle, which already has padding. Labels in the cells become the name of the
    /// row for screen readers.
    pub fn table(
        &mut self,
        id: impl Into<Id>,
        area: Rect,
        name: &str,
        columns: &[Column<'_>],
        rows: usize,
        state: &mut TableState,
        mut cell: impl FnMut(&mut Self, usize, usize, Rect),
    ) -> TableResponse {
        let id = id.into();
        let mut out = TableResponse::default();
        if state.current.is_some_and(|c| c >= rows) {
            state.current = rows.checked_sub(1);
        }
        while state.selected.last().is_some_and(|l| *l >= rows) {
            state.selected.pop_last();
        }

        let mut body = area;
        let header = body.cut_top(HEADER_HEIGHT);
        let has_bar = rows as f32 * ROW_HEIGHT > body.h + 0.5;
        let inner_width = area.w - if has_bar { 12.0 } else { 0.0 };
        let widths = layout(columns, &state.widths, inner_width);
        self.table_header(id, header, columns, &widths, state, &mut out);

        // The body takes the focus as a whole; arrow keys move the current row.
        let value = state.current.map(|c| format!("{} / {rows}", c + 1));
        let mut info = NodeInfo::new(Role::Group, name);
        info.keyboard_click = false;
        info.value = value.map(Into::into);
        let response = self.interact(id, body, info);
        if response.focused {
            self.table_keys(id, body.h, rows, state, &mut out);
        }

        let (ctrl, shift) = (is_down(VK_CONTROL), is_down(VK_SHIFT));
        let c = self.colors;
        let focus_visible = response.focused && self.context.focus_visible;
        self.scroll(id, body, |ui, place| {
            let hidden = (body.y - place.y).max(0.0);
            let first = (hidden / ROW_HEIGHT) as usize;
            let last = rows.min(((hidden + body.h) / ROW_HEIGHT).ceil() as usize);
            for row in first..last {
                let line = rect(place.x, place.y + row as f32 * ROW_HEIGHT, place.w, ROW_HEIGHT);
                let hovered = ui.is_hovered(line);
                let selected = state.selected.contains(&row);
                if selected {
                    ui.scene.fill(line, c.selected);
                } else if hovered {
                    ui.scene.fill(line, c.hover);
                } else if row % 2 == 1 {
                    ui.scene.fill(line, c.row_alternate);
                }

                let first_node = ui.context.nodes.len();
                let mut x = line.x;
                let taken_before = ui.context.active;
                for (column, width) in widths.iter().enumerate() {
                    let place = rect(x, line.y, *width, line.h);
                    x += width;
                    ui.scene.push_clip(place, 0.0);
                    cell(ui, row, column, place.inset_xy(10.0, 0.0));
                    ui.scene.pop_clip();
                }
                // Text in the cells becomes the name of the row; buttons and check boxes stay.
                let mut text = String::new();
                let mut kept = Vec::new();
                for node in ui.context.nodes.drain(first_node..) {
                    if node.role == Role::Text {
                        if !text.is_empty() {
                            text.push_str(", ");
                        }
                        text.push_str(&node.name);
                    } else {
                        kept.push(node);
                    }
                }
                let on_widget = ui.mouse().is_some_and(|m| kept.iter().any(|n| n.rect.contains(m)));
                let info = NodeInfo::new(Role::Row, text).selected(selected).mouse_only();
                let used_by_cell = ui.context.active != taken_before || on_widget;
                let active = ui.context.active;
                let row_response = ui.interact(id.with(("row", row)), line, info);
                if used_by_cell {
                    ui.context.active = active;
                } else if row_response.pressed || matches!(ui.event(), Event::Invoke(i) if *i == id.with(("row", row)))
                {
                    state.pick(row, ctrl, shift);
                    ui.context.focus = Some(id);
                    out.selection_changed = true;
                    if row_response.double_clicked {
                        out.activated = Some(row);
                    }
                } else if row_response.clicked && !row_response.hovered {
                    state.select(row);
                    out.selection_changed = true;
                } else if hovered && matches!(ui.event(), Event::MouseUp { button: MouseButton::Right }) {
                    if !selected {
                        state.select(row);
                        out.selection_changed = true;
                    }
                    ui.context.focus = Some(id);
                    out.context_menu = Some(row);
                }
                ui.context.nodes.extend(kept);
                if focus_visible && state.current == Some(row) {
                    ui.scene.rounded(
                        line.inset(1.0),
                        3.0,
                        minimalad_renderer::Color::TRANSPARENT,
                        Some((1.5, c.accent_text)),
                    );
                }
            }
            rows as f32 * ROW_HEIGHT
        });
        out
    }

    fn table_header(
        &mut self,
        id: Id,
        area: Rect,
        columns: &[Column<'_>],
        widths: &[f32],
        state: &mut TableState,
        out: &mut TableResponse,
    ) {
        let c = self.colors;
        self.scene.fill(area, c.header);
        let mut x = area.x;
        if !self.is_left_down() {
            state.resizing = None;
        }
        for (index, (column, width)) in columns.iter().zip(widths).enumerate() {
            let place = rect(x, area.y, *width, area.h);
            x += width;
            let grip = rect(x - 4.0, area.y, 8.0, area.h);
            let last = index + 1 == columns.len();
            if !last {
                self.context.tracked.push(grip);
                if self.is_hovered(grip) {
                    self.set_cursor(Cursor::SizeWe);
                    if let Event::MouseDown { button: MouseButton::Left, clicks } = self.context.event {
                        self.take_event();
                        self.context.active = Some(id.with("resize"));
                        if clicks == 2 {
                            state.widths.clear();
                        } else {
                            state.resizing = Some((index, self.press_origin().x, *width));
                        }
                    }
                }
            }
            let mut content = place.inset_xy(10.0, 0.0);
            if column.sortable {
                let info = NodeInfo::new(Role::Header, column.title).mouse_only();
                let response = self.interact(id.with(("header", index)), place, info);
                if response.clicked && state.resizing.is_none() {
                    state.sort = Some(match state.sort {
                        Some((at, descending)) if at == index => (index, !descending),
                        // Numbers are most useful from the largest down.
                        _ => (index, column.align == Align::End),
                    });
                    out.sort_changed = true;
                }
                if response.hovered {
                    self.scene.fill(place, c.hover);
                }
                if let Some((at, descending)) = state.sort
                    && at == index
                {
                    let arrow = content.cut_right(12.0);
                    let glyph = if descending { icons::CHEVRON_DOWN } else { icons::CHEVRON_UP };
                    self.icon(arrow, glyph, 8.0, c.header_text);
                }
            }
            let style = TextStyle::size(12.0).weight(600).align(column.align);
            self.label(content, column.title, style, c.header_text);
        }
        if let (Some((index, from, width)), Some(mouse)) = (state.resizing, self.mouse()) {
            self.set_cursor(Cursor::SizeWe);
            state.widths.resize(columns.len(), None);
            state.widths[index] = Some((width + mouse.x - from).max(columns[index].min_width.min(60.0)));
        }
        self.separator(rect(area.x, area.bottom() - 1.0, area.w, 1.0));
    }

    fn table_keys(&mut self, id: Id, view: f32, rows: usize, state: &mut TableState, out: &mut TableResponse) {
        let Event::Key(key) = self.context.event else {
            return;
        };
        if rows == 0 || key.alt || !self.is_reachable() {
            return;
        }
        let page = ((view / ROW_HEIGHT) as usize).saturating_sub(1).max(1);
        let current = state.current;
        let to = match VIRTUAL_KEY(key.code) {
            VK_DOWN => current.map_or(0, |c| (c + 1).min(rows - 1)),
            VK_UP => current.map_or(0, |c| c.saturating_sub(1)),
            VK_NEXT => current.map_or(0, |c| (c + page).min(rows - 1)),
            VK_PRIOR => current.map_or(0, |c| c.saturating_sub(page)),
            VK_HOME => 0,
            VK_END => rows - 1,
            VK_RETURN => {
                out.activated = current;
                self.take_event();
                return;
            }
            VK_SPACE => {
                out.toggled = current;
                self.take_event();
                return;
            }
            VK_RIGHT => {
                out.expand = current;
                self.take_event();
                return;
            }
            VK_LEFT => {
                out.collapse = current;
                self.take_event();
                return;
            }
            VK_APPS => {
                out.context_menu = current;
                self.take_event();
                return;
            }
            _ if key.ctrl('A') && state.multi_select => {
                state.selected = (0..rows).collect();
                out.selection_changed = true;
                self.take_event();
                return;
            }
            _ => return,
        };
        self.take_event();
        self.context.focus_visible = true;
        state.pick(to, false, key.shift);
        out.selection_changed = true;
        self.scroll_into_view(id, to as f32 * ROW_HEIGHT, (to + 1) as f32 * ROW_HEIGHT, view);
    }

    /// Text of a cell in the usual style.
    pub fn cell_text(&mut self, area: Rect, text: impl AsRef<str>, align: Align) {
        let color = self.colors.text;
        self.label(area, text, BODY.align(align), color);
    }
}

fn is_down(key: VIRTUAL_KEY) -> bool {
    // SAFETY: reads the keyboard state of this thread.
    unsafe { GetKeyState(key.0.into()) < 0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn columns_fill_the_width() {
        let columns = [Column::fixed("a", 100.0), Column::share("b", 2.0), Column::share("c", 1.0)];
        assert_eq!(layout(&columns, &[], 400.0), [100.0, 200.0, 100.0]);
        assert_eq!(layout(&columns, &[None, Some(150.0)], 400.0), [100.0, 150.0, 150.0]);
        let narrow = layout(&columns, &[], 230.0);
        assert!((narrow.iter().sum::<f32>() - 230.0).abs() < 0.01, "{narrow:?}");
    }

    #[test]
    fn selects_like_explorer() {
        let mut state = TableState::multi();
        state.pick(2, false, false);
        state.pick(5, false, true);
        assert_eq!(state.selected.iter().copied().collect::<Vec<_>>(), [2, 3, 4, 5]);
        state.pick(3, true, false);
        assert_eq!(state.selected.len(), 3);
        state.pick(1, false, false);
        assert_eq!(state.selected.iter().copied().collect::<Vec<_>>(), [1]);
        let mut single = TableState::default();
        single.pick(1, false, false);
        single.pick(4, true, true);
        assert_eq!(single.selected.iter().copied().collect::<Vec<_>>(), [4]);
    }
}
