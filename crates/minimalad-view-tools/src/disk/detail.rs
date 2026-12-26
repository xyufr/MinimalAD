//! One of the large files, with the other files next to it.

use minimalad_cleanup::format_size;
use minimalad_core::i18n::t;
use minimalad_core::tf;
use minimalad_disk::*;
use minimalad_toolkit::table::ROW_HEIGHT;
use minimalad_toolkit::ui::NodeInfo;
use minimalad_toolkit::widgets::{BODY, RowButton, TITLE};
use minimalad_toolkit::{Align, ButtonKind, Id, Rect, Role, Ui, icons, rect};

use super::{Action, Disk};
use crate::parts::*;

const MAX_SIBLINGS: usize = 30;

impl Disk {
    pub(super) fn detail_panel(
        &mut self,
        ui: &mut Ui<'_>,
        area: Rect,
        tree: &DiskScanTree,
        index: NodeId,
        actions: &mut Vec<Action>,
    ) {
        let mut area = area.inset_xy(12.0, 0.0);
        let mut bar = area.cut_top(32.0);
        let place = bar.cut_left(ui.button_width(t("DiskBack"), Some(icons::CHEVRON_LEFT)));
        if ui.button("detail-back", place, Some(icons::CHEVRON_LEFT), t("DiskBack"), ButtonKind::Secondary).clicked {
            actions.push(Action::Detail(None));
        }
        let place = bar.cut_right(ui.button_width(t("DiskLocate"), None));
        if ui.button("detail-locate", place, None, t("DiskLocate"), ButtonKind::Secondary).clicked {
            actions.push(Action::Locate(index));
        }
        area.cut_top(10.0);
        ui.scroll("disk-detail", area, |ui, place| {
            let mut rest = rect(place.x, place.y, place.w, f32::MAX);
            self.detail_content(ui, &mut rest, tree, index, actions);
            rest.y - place.y
        });
    }

    fn detail_content(
        &mut self,
        ui: &mut Ui<'_>,
        rest: &mut Rect,
        tree: &DiskScanTree,
        index: NodeId,
        actions: &mut Vec<Action>,
    ) {
        let c = ui.colors;
        let node = tree.node(index);
        let can_delete = self.can_delete(tree, index);

        let mut name = rect(rest.x, rest.y, rest.w, 20.0);
        let color = file_color(ui, tree.extension_of(index));
        swatch(ui, name.cut_left(12.0), color);
        name.cut_left(8.0);
        let used = ui.paragraph(name, &tree.name_of(index), TITLE, c.text);
        rest.cut_top(used.max(20.0) + 10.0);
        let buttons = [
            RowButton::new("detail-reveal", t("DiskReveal")),
            RowButton::new("detail-copy", t("DiskCopyPath")),
            RowButton::new("detail-recycle", t("DiskRecycle")).icon(icons::TRASH).enabled(can_delete),
            RowButton::new("detail-delete", t("DiskDeletePermanently")).enabled(can_delete),
        ];
        let (clicked, used) = ui.button_row(*rest, &buttons);
        match clicked {
            Some(0) => actions.push(Action::Reveal(index)),
            Some(1) => actions.push(Action::Copy(index)),
            Some(2) => actions.push(Action::Delete(vec![index], true)),
            Some(_) => actions.push(Action::Delete(vec![index], false)),
            None => {}
        }
        rest.cut_top(used + 14.0);

        let modified = node.modified.and_then(local_time).unwrap_or("-".into());
        let figures = [
            ("DiskAllocated", format_size(node.allocated)),
            ("DiskSize", format_size(node.size)),
            ("DiskPercent", percent(tree.percent_of(index, self.scope))),
            ("DiskModified", modified),
        ];
        for (mut place, (key, value)) in rest.cut_top(36.0).columns(4, 12.0).zip(figures) {
            ui.label(place.cut_top(16.0), t(key), CAPTION, c.text_secondary);
            ui.label(place, value, BODY.weight(600), c.text);
        }
        rest.cut_top(14.0);

        ui.label(rest.cut_top(16.0), t("DiskFullPath"), CAPTION, c.text_secondary);
        let used = ui.paragraph(*rest, &tree.path_of(index).display().to_string(), BODY, c.text);
        rest.cut_top(used + 14.0);

        let Some(parent) = node.parent else { return };
        ui.label(rest.cut_top(16.0), t("DiskParent"), CAPTION, c.text_secondary);
        let mut line = rest.cut_top(32.0);
        let recycle = line.cut_right(32.0);
        let can_delete_parent = self.can_delete(tree, parent);
        let kind = ButtonKind::Subtle;
        if ui
            .enabled(can_delete_parent, |ui| {
                ui.icon_button("parent-recycle", recycle, icons::TRASH, t("DiskRecycle"), kind)
            })
            .clicked
        {
            actions.push(Action::Delete(vec![parent], true));
        }
        if ui.icon_button("parent-locate", line.cut_right(32.0), icons::SEARCH, t("DiskLocate"), kind).clicked {
            actions.push(Action::Locate(parent));
        }
        let folder = tree.node(parent);
        ui.label(
            line,
            tf!("DiskParentFmt", tree.name_of(parent), format_size(folder.allocated), folder.files),
            BODY,
            c.text,
        );
        rest.cut_top(10.0);
        self.siblings(ui, rest, tree, index, parent, actions);
        rest.cut_top(10.0);
    }

    fn siblings(
        &mut self,
        ui: &mut Ui<'_>,
        rest: &mut Rect,
        tree: &DiskScanTree,
        index: NodeId,
        parent: NodeId,
        actions: &mut Vec<Action>,
    ) {
        let c = ui.colors;
        if self.siblings_of != Some((index, self.version)) {
            let page = tree.children(parent, DiskSort::Allocated, false, None, usize::MAX);
            let files = page.items.into_iter().filter(|i| *i != index && !tree.is_folder(*i));
            self.siblings = files.take(MAX_SIBLINGS).collect();
            self.siblings_of = Some((index, self.version));
        }
        if self.siblings.is_empty() {
            return;
        }
        ui.label(rest.cut_top(20.0), t("DiskSiblings"), CAPTION, c.text_secondary);
        for sibling in self.siblings.clone() {
            let mut line = rest.cut_top(ROW_HEIGHT);
            let recycle = line.cut_right(32.0);
            let can_delete = self.can_delete(tree, sibling);
            let id = Id::from(("sibling", sibling as usize));
            let clicked = ui.enabled(can_delete, |ui| {
                ui.icon_button(id.with("recycle"), recycle, icons::TRASH, t("DiskRecycle"), ButtonKind::Subtle).clicked
            });
            if clicked {
                actions.push(Action::Delete(vec![sibling], true));
            }
            let name = tree.name_of(sibling);
            let size = format_size(tree.allocated(sibling));
            let info = NodeInfo::new(Role::Button, name.as_str()).value(size.as_str());
            let response = ui.interact(id, line, info);
            if response.hovered {
                ui.scene.rounded(line, 5.0, c.hover, None);
            }
            ui.focus_ring(&response, 5.0);
            if response.clicked {
                actions.push(Action::Detail(Some(sibling)));
            }
            let mut inside = line.inset_xy(6.0, 0.0);
            let color = file_color(ui, tree.extension_of(sibling));
            swatch(ui, inside.cut_left(12.0), color);
            inside.cut_left(8.0);
            ui.cell_text(inside.cut_right(84.0), size, Align::End);
            ui.label(inside, name, BODY, c.text);
        }
    }
}
