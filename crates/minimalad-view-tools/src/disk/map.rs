//! The treemap: how much space everything takes, as areas.

use minimalad_cleanup::format_size;
use minimalad_core::i18n::t;
use minimalad_disk::{DiskScanTree, Measure, NodeId, ROOT, TreemapOptions, TreemapRect, layout};
use minimalad_toolkit::ui::NodeInfo;
use minimalad_toolkit::widgets::{BODY, SMALL};
use minimalad_toolkit::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;

use super::Action;
use crate::parts::{CAPTION, file_color};

const HEADER: f32 = 17.0;

#[derive(Default)]
pub(super) struct Map {
    /// The folder that fills the area.
    pub root: NodeId,
    tiles: Vec<TreemapRect>,
    /// What the tiles were made for.
    made_for: Option<(NodeId, f32, f32, Measure, u32)>,
}

fn place(area: Rect, r: &TreemapRect) -> Rect {
    rect(area.x + r.rect.x, area.y + r.rect.y, r.rect.width, r.rect.height)
}

impl Map {
    /// `version` changes with the content of the tree.
    pub fn ui(
        &mut self,
        ui: &mut Ui<'_>,
        area: Rect,
        tree: &DiskScanTree,
        selected: NodeId,
        version: u32,
        actions: &mut Vec<Action>,
    ) {
        let c = ui.colors;
        let mut area = area.inset_xy(8.0, 0.0);
        area.cut_bottom(8.0);
        let mut bar = area.cut_top(32.0);
        let up = bar.cut_left(32.0);
        let parent = tree.node(self.root).parent;
        if ui
            .enabled(parent.is_some(), |ui| {
                ui.icon_button("map-up", up, icons::CHEVRON_UP, t("DiskMapUp"), ButtonKind::Subtle)
            })
            .clicked
        {
            actions.extend(parent.map(Action::Zoom));
        }
        bar.cut_left(8.0);
        ui.label(bar, tree.path_of(self.root).display().to_string(), SMALL, c.text_secondary);
        area.cut_top(4.0);

        let key = (self.root, area.w, area.h, tree.measure(), version);
        if self.made_for != Some(key) {
            self.made_for = Some(key);
            let options =
                TreemapOptions { max_items: 1500, min_area: 50.0, max_depth: 8, padding: 2.0, header: HEADER };
            let space = minimalad_disk::Rect { x: 0.0, y: 0.0, width: area.w, height: area.h };
            self.tiles = layout(tree, self.root, space, &options);
        }
        if self.tiles.is_empty() {
            ui.empty_state(area, icons::FOLDER, t("DiskMapEmpty"));
            return;
        }

        let id = Id::new("disk-map");
        let mut info = NodeInfo::new(Role::Group, t("DiskMap"));
        info.keyboard_click = false;
        if selected != ROOT {
            info = info.value(tree.path_of(selected).display().to_string());
        }
        let response = ui.interact(id, area, info);
        let under_mouse =
            ui.track_mouse(area).and_then(|m| self.tiles.iter().rev().find(|r| place(area, r).contains(m)).copied());

        ui.scene.push_clip(area, 6.0);
        ui.scene.fill(area, c.track);
        for tile in &self.tiles {
            draw_tile(ui, place(area, tile), tile, tree);
        }
        if let Some(tile) = &under_mouse {
            ui.scene.rounded(place(area, tile), 2.0, c.hover, Some((1.0, c.text)));
        }
        if let Some(tile) = self.tiles.iter().find(|r| r.id == selected) {
            ui.scene.rounded(place(area, tile).inset(1.0), 2.0, Color::TRANSPARENT, Some((2.5, c.accent_text)));
        }
        ui.scene.pop_clip();
        ui.focus_ring(&response, 6.0);

        if let Some(tile) = under_mouse {
            let amount = format_size(tree.amount(tile.id));
            let text = format!("{}\n{amount}\n{}", tree.path_below(tile.id, self.root), t("DiskMapHint"));
            ui.tooltip(id.with(tile.id), place(area, &tile), text);
            if response.pressed || ui.wants_context_menu(area, false) {
                actions.push(Action::Select(tile.id, true));
            }
            if response.double_clicked {
                self.open(tree, tile.id, actions);
            } else if ui.wants_context_menu(area, false) {
                actions.push(Action::Menu(tile.id));
            }
        }
        if response.focused {
            self.keys(ui, tree, selected, area, actions);
        }
    }

    /// One level down on the way to what was clicked.
    fn open(&self, tree: &DiskScanTree, index: NodeId, actions: &mut Vec<Action>) {
        let step = std::iter::once(index)
            .chain(tree.ancestors(index))
            .take_while(|i| *i != self.root)
            .filter(|i| tree.is_folder(*i) && tree.has_children(*i))
            .last();
        actions.push(step.map_or(Action::Reveal(index), Action::Zoom));
    }

    fn keys(&self, ui: &mut Ui<'_>, tree: &DiskScanTree, selected: NodeId, area: Rect, actions: &mut Vec<Action>) {
        let current = self.tiles.iter().find(|r| r.id == selected);
        for (key, x, y) in [(VK_LEFT, -1.0, 0.0), (VK_RIGHT, 1.0, 0.0), (VK_UP, 0.0, -1.0), (VK_DOWN, 0.0, 1.0)] {
            if !ui.take_key(|k| k.plain(key)) {
                continue;
            }
            let next = match current {
                None => self.tiles.first(),
                // The nearest one in this direction. Being off to the side counts more than being far.
                Some(from) => {
                    let start = place(area, from).center();
                    let distance = |r: &TreemapRect| {
                        let to = place(area, r).center();
                        let (dx, dy) = (to.x - start.x, to.y - start.y);
                        let ahead = dx * x + dy * y;
                        (ahead > 1.0).then(|| ahead + 3.0 * (dx * y).abs().max((dy * x).abs()))
                    };
                    let same_level = self.tiles.iter().filter(|r| r.depth == from.depth);
                    let near = same_level.filter_map(|r| Some((distance(r)?, r)));
                    near.min_by(|a, b| a.0.total_cmp(&b.0)).map(|(_, r)| r)
                }
            };
            actions.extend(next.map(|r| Action::Select(r.id, true)));
        }
        if current.is_some() && ui.take_key(|k| k.plain(VK_RETURN)) {
            if tree.is_folder(selected) && tree.has_children(selected) {
                actions.push(Action::Zoom(selected));
            } else {
                actions.push(Action::Reveal(selected));
            }
        }
        if ui.take_key(|k| k.plain(VK_BACK)) {
            actions.extend(tree.node(self.root).parent.map(Action::Zoom));
        }
        if current.is_some() && ui.wants_context_menu(Rect::EMPTY, true) {
            actions.push(Action::Menu(selected));
        }
    }
}

fn draw_tile(ui: &mut Ui<'_>, area: Rect, tile: &TreemapRect, tree: &DiskScanTree) {
    let c = ui.colors;
    let shape = area.inset(0.5);
    let is_folder = tree.is_folder(tile.id);
    let (fill, border) = if is_folder {
        let level = f32::from(tile.depth % 4) * 0.06;
        (c.header.mix(c.text_muted, level), c.input_border)
    } else {
        let color = file_color(ui, tree.extension_of(tile.id));
        (color.mix(c.card, if c.dark { 0.55 } else { 0.62 }), color.mix(c.card, 0.25))
    };
    ui.scene.rounded(shape, 2.0, fill, Some((1.0, border)));
    // Letters that do not fit say nothing.
    if shape.w < 56.0 || shape.h < 14.0 {
        return;
    }
    let text = rect(shape.x + 5.0, shape.y, shape.w - 8.0, if is_folder { HEADER + 1.0 } else { shape.h.min(20.0) });
    let style = if is_folder { CAPTION.weight(600) } else { CAPTION };
    ui.scene.text(text, tree.name_of(tile.id), style, c.text);
    if !is_folder && shape.h >= 38.0 && shape.w >= 60.0 {
        let line = rect(text.x, text.y + 17.0, text.w, 16.0);
        ui.scene.text(line, format_size(tree.amount(tile.id)), TextStyle { size: 11.0, ..BODY }, c.text_secondary);
    }
}
