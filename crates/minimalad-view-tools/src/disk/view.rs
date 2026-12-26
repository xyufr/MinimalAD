//! Draws the disk usage page.

use minimalad_cleanup::format_size;
use minimalad_core::i18n::t;
use minimalad_core::tf;
use minimalad_disk::*;
use minimalad_toolkit::ui::NodeInfo;
use minimalad_toolkit::widgets::{BODY, RowButton, SMALL, TITLE};
use minimalad_toolkit::{
    Align, ButtonKind, Column, Event, Flow, Id, MenuItem, Rect, Role, Size, TableResponse, Ui, icons, rect,
};

use super::work::lock;
use super::{Action, Disk, Mode};
use crate::parts::*;

pub(super) const ALLOCATED_COLUMN: usize = 3;
const MAX_INDENT: u16 = 12;
const CLOUD: &str = "\u{E753}";
const LINK: &str = "\u{E71B}";
const COMPRESSED: &str = "\u{E73F}";
const SPARSE: &str = "\u{E80A}";
const REMOVABLE: &str = "\u{E88E}";

const SORTS: [Option<DiskSort>; 7] = [
    None,
    Some(DiskSort::Name),
    None,
    Some(DiskSort::Allocated),
    Some(DiskSort::Size),
    Some(DiskSort::Files),
    Some(DiskSort::Folders),
];

/// Icon and text for everything that is special about a file.
fn marks(node: &DiskNode) -> impl Iterator<Item = (&'static str, &'static str)> + use<> {
    let (marks, is_link) = (node.marks, node.is_link);
    [
        (is_link, LINK, "DiskMarkLink"),
        (marks.has(DiskMarks::HARD_LINK), LINK, "DiskMarkHardLink"),
        (marks.has(DiskMarks::CLOUD), CLOUD, "DiskMarkCloud"),
        (marks.has(DiskMarks::COMPRESSED), COMPRESSED, "DiskMarkCompressed"),
        (marks.has(DiskMarks::SPARSE), SPARSE, "DiskMarkSparse"),
    ]
    .into_iter()
    .filter(|(on, ..)| *on)
    .map(|(_, icon, key)| (icon, t(key)))
}

pub(super) fn extension_name(extension: &str) -> &str {
    if extension.is_empty() { t("DiskNoExtension") } else { extension }
}

impl Disk {
    pub(super) fn ui(&mut self, ui: &mut Ui<'_>, area: Rect) {
        self.poll(ui);
        let mut actions = Vec::new();
        if let Some(chosen) = ui.menu_result("disk-row-menu") {
            actions.extend(self.menu.get(chosen).cloned());
        }
        let shared = self.tree.clone();
        let guard = shared.as_ref().map(|s| s.read());
        let tree = guard.as_deref();
        let is_busy = self.is_busy();

        let mut page = area;
        ui.enabled(!is_busy, |ui| {
            let text = t("DiskRescan");
            let width = ui.button_width(text, Some(icons::SEARCH));
            let place = page_header(ui, &mut page, t("TabDiskUsage"), t("DiskIntro"), width);
            let kind = ButtonKind::Primary;
            if ui.button("disk-scan", place, Some(icons::SEARCH), text, kind).clicked {
                actions.extend(self.target.clone().map(Action::Scan));
            }
        });
        let body = page;
        ui.enabled(!is_busy, |ui| {
            self.toolbar(ui, page.cut_top(32.0), tree, &mut actions);
            page.cut_top(12.0);
            let used = self.volumes(ui, page, &mut actions);
            page.cut_top(used);
            self.selection(ui, page.cut_top(54.0), tree);
            page.cut_top(12.0);
            if let Some(tree) = tree.filter(|_| !self.queue.is_empty()) {
                let bar = page.cut_bottom(48.0);
                page.cut_bottom(12.0);
                self.queue_bar(ui, bar, tree, &mut actions);
            }
            let types = page.cut_right((page.w * 0.34).clamp(236.0, 340.0));
            page.cut_right(12.0);
            self.main_panel(ui, page, tree, &mut actions);
            self.types_panel(ui, types, tree, &mut actions);
        });

        self.busy_panel(ui, body, &mut actions);
        if self.show_issues
            && let Some(tree) = tree
        {
            issues_dialog(ui, tree, &mut actions);
        }
        if let Some(question) = &self.question
            && let Some(answer) = ui.prompt("disk-question", &question.prompt)
            && let Some(question) = self.question.take()
            && answer == 0
        {
            self.start_deletion(ui, question);
        }
        drop(guard);
        for action in actions {
            self.apply(ui, action);
        }
    }

    fn busy_panel(&mut self, ui: &mut Ui<'_>, area: Rect, actions: &mut Vec<Action>) {
        if let Some(scan) = &self.scan {
            let is_paused = scan.control.is_paused();
            let (text, path) = match &*lock(&scan.progress) {
                Some(p) => {
                    (tf!("DiskScanningFmt", p.files, p.folders, format_size(p.allocated)), p.path.display().to_string())
                }
                None => (t("DiskScanning").to_owned(), scan.path.display().to_string()),
            };
            let can_stop = !scan.control.is_cancelled();
            let pause = t(if is_paused { "RecordResume" } else { "RecordPause" });
            let buttons = [("disk-pause", pause, can_stop), ("disk-stop", t("DiskStop"), can_stop)];
            let path = if is_paused { t("KpiPaused").to_owned() } else { path };
            match busy(ui, area, &text, &path, is_paused, &buttons) {
                Some("disk-pause") => actions.push(Action::Pause(!is_paused)),
                Some(_) => actions.push(Action::Stop),
                None => {}
            }
        } else if let Some(deletion) = &self.deletion {
            let text = t(if deletion.to_recycle_bin { "DiskRecycling" } else { "DiskDeleting" });
            let path = lock(&deletion.current).clone();
            busy(ui, area, text, &path, false, &[]);
        }
    }

    // --- What to scan, and what to do with the selection ---

    fn toolbar(&mut self, ui: &mut Ui<'_>, area: Rect, tree: Option<&DiskScanTree>, actions: &mut Vec<Action>) {
        let mut area = area;
        let roomy = area.w >= 940.0;

        let text = t("DiskDelete");
        let place = area.cut_right(ui.button_width(text, Some(icons::TRASH)));
        let can_delete = tree.is_some_and(|tree| self.can_delete(tree, self.selected));
        if let Some(choice) = ui.menu_result("disk-delete") {
            actions.push(Action::Delete(vec![self.selected], choice == 0));
        }
        let kind = ButtonKind::Secondary;
        if ui.enabled(can_delete, |ui| ui.button("disk-delete", place, Some(icons::TRASH), text, kind)).clicked {
            let items = ["DiskRecycle", "DiskDeletePermanently"].map(|key| MenuItem::new(t(key)));
            ui.open_menu_below("disk-delete", place, items.into());
        }
        if tree.is_some() && !can_delete {
            let hint = if self.selected == ROOT { "DiskSelectHint" } else { "DiskProtectedHint" };
            ui.tooltip("disk-delete-hint", place, t(hint));
        }
        area.cut_right(8.0);

        let text = t("DiskReveal");
        let width = ui.button_width(if roomy { text } else { "" }, Some(icons::FOLDER_OPEN));
        let place = area.cut_right(width);
        let clicked = ui.enabled(tree.is_some(), |ui| {
            if roomy {
                ui.button("disk-reveal", place, Some(icons::FOLDER_OPEN), text, kind).clicked
            } else {
                ui.icon_button("disk-reveal", place, icons::FOLDER_OPEN, text, kind).clicked
            }
        });
        if clicked {
            actions.push(Action::Reveal(self.selected));
        }
        area.cut_right(8.0);

        let items = [t("DiskAllocated"), t("DiskSize")];
        let widest = items.iter().map(|i| ui.measure(i, &SMALL.weight(600), 0.0).w).fold(0.0, f32::max);
        let place = area.cut_right(2.0 * (widest + 20.0) + 6.0);
        let selected = usize::from(self.measure == Measure::Size);
        if let Some(chosen) = ui.segmented("disk-measure", place, t("DiskMeasure"), &items, selected) {
            actions.push(Action::Measure([Measure::Allocated, Measure::Size][chosen]));
        }
        ui.tooltip("disk-measure-hint", place, format!("{}\n{}", t("DiskMeasure"), t("DiskAllocatedHint")));
        area.cut_right(8.0);

        let issues = tree.map_or(0, DiskScanTree::issue_count);
        if issues > 0 {
            let text = tf!("DiskIssuesFmt", issues);
            let width = ui.button_width(&text, Some(icons::WARNING)).min(area.w / 2.0);
            let place = area.cut_right(width);
            if ui.button("disk-issues", place, Some(icons::WARNING), &text, kind).clicked {
                actions.push(Action::Issues(true));
            }
            area.cut_right(8.0);
        }

        self.target_button(ui, area, actions);
    }

    fn target_button(&mut self, ui: &mut Ui<'_>, area: Rect, actions: &mut Vec<Action>) {
        let volumes = self.places.volumes.iter();
        let known: Vec<(String, _)> = volumes
            .map(|v| (format!("{}  {}", v.path.display(), v.label).trim_end().to_owned(), &v.path))
            .chain(self.places.folders.iter().map(|f| (f.display().to_string(), f)))
            .collect();
        if let Some(chosen) = ui.menu_result("disk-target") {
            actions.push(known.get(chosen).map_or(Action::ChooseFolder, |(_, path)| Action::Scan((*path).clone())));
        }
        let shown = self.target.as_ref().map_or(t("DiskTarget").to_owned(), |p| p.display().to_string());
        let wanted = ui.button_width(&shown, Some(icons::FOLDER)) + 24.0;
        let place = rect(area.x, area.y, area.w.min(wanted.max(160.0)), area.h);
        let response = ui.button("disk-target", place, Some(icons::FOLDER), &shown, ButtonKind::Secondary);
        ui.name_last(&format!("{}: {shown}", t("DiskTarget")));
        if place.w >= wanted {
            let arrow = { place }.cut_right(28.0);
            ui.icon(arrow, icons::CHEVRON_DOWN, 9.0, ui.colors.text_secondary);
        }
        ui.tooltip("disk-target-hint", place, format!("{}\n{shown}", t("DiskTarget")));
        if response.clicked {
            let icons =
                std::iter::repeat_n(icons::DRIVE, self.places.volumes.len()).chain(std::iter::repeat(icons::FOLDER));
            let mut items: Vec<_> =
                known.iter().zip(icons).map(|((text, _), icon)| MenuItem::new(text.as_str()).icon(icon)).collect();
            items.push(MenuItem::new(t("DiskChooseFolder")).icon(icons::MORE));
            ui.open_menu_below("disk-target", place, items);
        }
    }

    /// Returns the height it used.
    fn volumes(&mut self, ui: &mut Ui<'_>, area: Rect, actions: &mut Vec<Action>) -> f32 {
        const HEIGHT: f32 = 60.0;
        let count = self.places.volumes.len();
        if count == 0 {
            return 0.0;
        }
        let c = ui.colors;
        let width = ((area.w + 8.0) / count as f32 - 8.0).clamp(126.0, 250.0);
        let mut flow = Flow::new(area, 8.0);
        for (index, volume) in self.places.volumes.iter().enumerate() {
            let place = flow.place(width, HEIGHT).snapped(ui.scale);
            let drive = volume.path.display().to_string();
            let name = match volume.label.as_str() {
                "" => drive,
                label => format!("{label} ({})", drive.trim_end_matches('\\')),
            };
            let usage =
                tf!("DiskVolumeFmt", format_size(volume.used()), format_size(volume.total), format_size(volume.free));
            let id = Id::from(("disk-volume", index));
            let response = ui.interact(id, place, NodeInfo::new(Role::Button, name.as_str()).value(usage.as_str()));
            let border = if response.hovered { c.accent_text } else { c.card_border };
            ui.scene.rounded(place, 8.0, c.card, Some((1.0, border)));
            let mut inside = place.inset_xy(10.0, 7.0);
            let mut line = inside.cut_top(20.0);
            let icon = if volume.is_removable { REMOVABLE } else { icons::DRIVE };
            ui.icon(line.cut_left(16.0), icon, 14.0, c.text_secondary);
            line.cut_left(8.0);
            ui.label(line, &name, BODY.weight(600), c.text);
            inside.cut_top(3.0);
            let share = volume.used_percent();
            let color = match share {
                90.0.. => c.danger,
                75.0.. => c.warn_text,
                _ => c.accent,
            };
            let bar = inside.cut_top(5.0);
            ui.scene.rounded(bar, 2.5, c.track, None);
            let filled = rect(bar.x, bar.y, (bar.w * share as f32 / 100.0).max(5.0), bar.h);
            ui.scene.rounded(filled, 2.5, color, None);
            ui.label(inside, tf!("DiskFreeFmt", format_size(volume.free)), CAPTION, c.text_secondary);
            ui.tooltip(id, place, usage);
            ui.focus_ring(&response, 8.0);
            if response.clicked {
                actions.push(Action::Scan(volume.path.clone()));
            }
        }
        flow.height() + 12.0
    }

    /// The selection in numbers.
    fn selection(&mut self, ui: &mut Ui<'_>, area: Rect, tree: Option<&DiskScanTree>) {
        let c = ui.colors;
        let mut inside = ui.card(area, 0.0).inset_xy(16.0, 8.0);
        let node = tree.map(|t| t.node(self.selected));
        let value = |f: fn(&DiskNode) -> String| node.as_ref().map_or("-".to_owned(), f);
        let figures = [
            ("DiskFolders", value(|n| number(n.folders))),
            ("DiskFiles", value(|n| number(n.files))),
            ("DiskAllocated", value(|n| format_size(n.allocated))),
            ("DiskSize", value(|n| format_size(n.size))),
        ];
        for (key, value) in figures {
            let width = ui.measure(&value, &FIGURE, 0.0).w.max(ui.measure(t(key), &CAPTION, 0.0).w).max(56.0) + 2.0;
            let mut place = inside.cut_right(width);
            inside.cut_right(18.0);
            ui.label(place.cut_top(16.0), t(key), CAPTION, c.text_secondary);
            ui.label(place, value, FIGURE, c.text);
        }
        let caption: Vec<&str> =
            std::iter::once(t("DiskSelected")).chain(node.iter().flat_map(marks).map(|(_, text)| text)).collect();
        ui.label(inside.cut_top(16.0), caption.join("  ·  "), CAPTION, c.text_secondary);
        let path = tree.map_or("-".to_owned(), |t| t.path_of(self.selected).display().to_string());
        ui.label(inside, path, FIGURE, c.text);
    }

    fn queue_bar(&mut self, ui: &mut Ui<'_>, area: Rect, tree: &DiskScanTree, actions: &mut Vec<Action>) {
        let c = ui.colors;
        let mut inside = ui.card(area, 0.0).inset_xy(16.0, 8.0);
        let buttons = [
            RowButton::new("queue-clear", t("DiskQueueClear")),
            RowButton::new("queue-delete", t("DiskDeletePermanently")),
            RowButton::new("queue-recycle", t("DiskRecycle")).primary(),
        ];
        let place = inside.cut_right(buttons_width(ui, &buttons).min(inside.w - 90.0));
        inside.cut_right(12.0);
        // Files inside a checked folder are not counted twice.
        let bytes = tree.top_level(self.queue.iter().copied()).iter().map(|i| tree.allocated(*i)).sum();
        ui.label(inside, tf!("DiskQueueFmt", self.queue.len(), format_size(bytes)), TITLE, c.text);
        let all = || self.queue.iter().copied().collect();
        match ui.dialog_buttons(place, &buttons) {
            Some(0) => actions.push(Action::ClearQueue),
            Some(1) => actions.push(Action::Delete(all(), false)),
            Some(_) => actions.push(Action::Delete(all(), true)),
            None => {}
        }
    }

    // --- Folders, treemap and large files ---

    fn main_panel(&mut self, ui: &mut Ui<'_>, area: Rect, tree: Option<&DiskScanTree>, actions: &mut Vec<Action>) {
        ui.card_filled(area, |ui, mut inside| {
            let mut bar = inside.cut_top(46.0).inset_xy(8.0, 8.0);
            let modes = [(Mode::Tree, "DiskTree"), (Mode::Map, "DiskMap"), (Mode::Large, "DiskLargeFiles")];
            let texts = modes.map(|(_, key)| t(key));
            let widest = texts.iter().map(|i| ui.measure(i, &SMALL.weight(600), 0.0).w).fold(0.0, f32::max);
            let selected = modes.iter().position(|(m, _)| *m == self.mode).unwrap_or(0);
            let place = bar.cut_left(3.0 * (widest + 18.0) + 6.0);
            if let Some(chosen) = ui.segmented("disk-mode", place, t("TabDiskUsage"), &texts, selected) {
                actions.push(Action::Mode(modes[chosen].0));
            }
            bar.cut_left(8.0);
            let place = bar.cut_right(bar.w.min(200.0));
            if self.mode != Mode::Map && ui.search_box("disk-search", place, t("DiskSearch"), &mut self.search) {
                self.search_soon(super::SEARCH_DELAY);
            }

            let Some(tree) = tree else {
                ui.empty_state(inside, icons::DRIVE, t("DiskEmptyHint"));
                return;
            };
            match self.mode {
                Mode::Tree => self.tree_table(ui, inside, tree, actions),
                Mode::Map => {
                    let mut map = std::mem::take(&mut self.map);
                    map.ui(ui, inside, tree, self.selected, self.version, actions);
                    self.map = map;
                }
                Mode::Large => match self.detail {
                    Some(index) => self.detail_panel(ui, inside, tree, index, actions),
                    None => self.large_table(ui, inside, tree, actions),
                },
            }
        });
    }

    fn check(&mut self, ui: &mut Ui<'_>, area: Rect, tree: &DiskScanTree, index: NodeId, actions: &mut Vec<Action>) {
        let mut on = self.queue.contains(&index);
        let can_delete = self.can_delete(tree, index);
        let name = tree.name_of(index);
        let place = rect(area.x, area.y, 18.0, area.h);
        if ui.enabled(can_delete, |ui| {
            ui.check_box_named(Id::from(("queue", index as usize)), place, &mut on, "", &name)
        }) {
            actions.push(Action::Queue(index, on));
        }
        let hint = if can_delete { "DiskQueueHint" } else { "DiskProtectedHint" };
        ui.tooltip(Id::from(("queue-hint", index as usize)), place, t(hint));
    }

    fn tree_table(&mut self, ui: &mut Ui<'_>, area: Rect, tree: &DiskScanTree, actions: &mut Vec<Action>) {
        if self.rows.is_empty() {
            ui.empty_state(area, icons::SEARCH, t("DiskNoMatches"));
            return;
        }
        let c = ui.colors;
        let is_narrow = area.w < 560.0;
        let width = |wide: f32| if is_narrow { 80.0 } else { wide };
        let all = [
            Column::fixed("", 38.0).min(38.0),
            Column::share(t("DiskName"), 1.0).min(140.0).sortable(),
            Column::fixed(t("DiskPercent"), width(96.0)).min(76.0),
            Column::fixed(t("DiskAllocated"), width(96.0) + 4.0).min(78.0).end().sortable(),
            Column::fixed(t("DiskSize"), width(88.0)).min(74.0).end().sortable(),
            Column::fixed(t("DiskFiles"), 86.0).min(74.0).end().sortable(),
            Column::fixed(t("DiskFolders"), 86.0).min(74.0).end().sortable(),
        ];
        let shown = if area.w >= 700.0 {
            7
        } else if area.w >= 600.0 {
            6
        } else {
            5
        };
        self.scroll_to_selected(ui, area.h - 34.0);
        let rows = std::mem::take(&mut self.rows);
        let mut state = std::mem::take(&mut self.tree_table);
        let count = rows.len();
        let out =
            ui.table("disk-tree", area, t("DiskTree"), &all[..shown], count, &mut state, |ui, row, column, area| {
                let row = &rows[row];
                let mut area = area;
                if column == 1 {
                    area.cut_left(f32::from(row.depth.min(MAX_INDENT)) * 14.0);
                }
                if row.hidden > 0 {
                    if column == 1 {
                        ui.label(area, tf!("DiskShowMoreFmt", row.hidden), BODY, c.accent_text);
                    }
                    return;
                }
                let node = tree.node(row.index);
                match column {
                    0 => self.check(ui, area, tree, row.index, actions),
                    1 => {
                        let arrow = area.cut_left(18.0);
                        if row.has_children {
                            let info = NodeInfo::new(Role::Button, t("DiskExpand")).mouse_only();
                            let id = Id::from(("expand", row.index as usize));
                            if ui.interact(id, arrow, info).clicked {
                                actions.push(Action::Toggle(row.index));
                            }
                            let icon = if row.is_expanded { icons::CHEVRON_DOWN } else { icons::CHEVRON_RIGHT };
                            ui.icon(arrow, icon, 9.0, c.text_secondary);
                        }
                        self.name_cell(ui, area, tree, row.index, &node);
                    }
                    2 => share_bar(ui, area, tree.percent_of_parent(row.index)),
                    3 => ui.cell_text(area, format_size(node.allocated), Align::End),
                    4 => ui.cell_text(area, format_size(node.size), Align::End),
                    5 => ui.cell_text(area, number(node.files), Align::End),
                    _ => ui.cell_text(area, number(node.folders), Align::End),
                }
            });
        self.rows = rows;
        self.tree_table = state;
        self.tree_response(out, actions);
    }

    fn tree_response(&mut self, out: TableResponse, actions: &mut Vec<Action>) {
        if let (true, Some((column, descending))) = (out.sort_changed, self.tree_table.sort)
            && let Some(Some(sort)) = SORTS.get(column)
        {
            actions.push(Action::Sort(*sort, !descending));
        }
        let row = |at: Option<usize>| at.and_then(|r| self.rows.get(r)).copied();
        if let Some(row) = row(self.tree_table.current).filter(|r| out.selection_changed && r.hidden == 0) {
            actions.push(Action::Select(row.index, true));
        }
        if let Some(row) = row(out.context_menu).filter(|r| r.hidden == 0) {
            actions.push(Action::Menu(row.index));
        }
        if let Some(row) = row(out.toggled).filter(|r| r.hidden == 0) {
            actions.push(Action::Queue(row.index, !self.queue.contains(&row.index)));
        }
        if let Some(row) = row(out.activated) {
            actions.push(if row.hidden > 0 {
                Action::ShowAll(row.index)
            } else if row.has_children {
                Action::Toggle(row.index)
            } else {
                Action::Reveal(row.index)
            });
        }
        if let Some(row) = row(out.expand).filter(|r| r.has_children && !r.is_expanded) {
            actions.push(Action::Toggle(row.index));
        }
        if let Some(row) = row(out.collapse).filter(|r| r.is_expanded) {
            actions.push(Action::Toggle(row.index));
        }
    }

    fn name_cell(&self, ui: &mut Ui<'_>, area: Rect, tree: &DiskScanTree, index: NodeId, node: &DiskNode) {
        let c = ui.colors;
        let mut area = area;
        let icon = if node.is_folder { icons::FOLDER } else { icons::FILE };
        let color = if node.is_folder { c.series[1] } else { file_color(ui, tree.extension_of(index)) };
        ui.icon(area.cut_left(16.0), icon, 14.0, color);
        area.cut_left(6.0);
        for (icon, text) in marks(node) {
            let place = area.cut_right(18.0);
            ui.icon(place, icon, 12.0, c.text_muted);
            ui.tooltip(Id::new(text).with(index), place, text);
        }
        ui.label(area, tree.name_of(index), BODY, c.text);
    }

    fn large_table(&mut self, ui: &mut Ui<'_>, area: Rect, tree: &DiskScanTree, actions: &mut Vec<Action>) {
        let c = ui.colors;
        let mut area = area;
        if self.scope != ROOT || self.extension.is_some() {
            let bar = area.cut_top(36.0).inset_xy(8.0, 0.0);
            let mut flow = Flow::new(rect(bar.x, bar.y, bar.w, 28.0), 8.0);
            let mut chip = |ui: &mut Ui<'_>, id: &'static str, text: &str, hint: &str| {
                let width = ui.button_width(text, Some(icons::CLOSE)).min((bar.w - 8.0) / 2.0);
                let place = flow.place(width, 28.0);
                ui.tooltip(Id::new(id).with("hint"), place, hint);
                ui.button(id, place, Some(icons::CLOSE), text, ButtonKind::Secondary).clicked
            };
            if self.scope != ROOT && chip(ui, "disk-scope", &tree.name_of(self.scope), t("DiskScopeReset")) {
                actions.push(Action::ResetScope);
            }
            if let Some(extension) = &self.extension
                && chip(ui, "disk-filter", extension_name(extension), t("DiskFilterReset"))
            {
                actions.push(Action::Extension(None));
            }
        }
        if self.large.is_empty() {
            if self.lists.is_running() || self.want_lists {
                ui.loading(area, "");
            } else {
                ui.empty_state(area, icons::SEARCH, t("DiskNoMatches"));
            }
            return;
        }
        let columns = [
            Column::fixed("", 38.0).min(38.0),
            Column::share(t("DiskName"), 1.0).min(150.0),
            Column::fixed(t("DiskPercent"), 90.0).min(78.0),
            Column::fixed(t("DiskAllocated"), 92.0).min(78.0).end(),
            Column::fixed(t("DiskSize"), 86.0).min(74.0).end(),
        ];
        let shown = if area.w >= 560.0 { 5 } else { 4 };
        let by_mouse = matches!(ui.event(), Event::MouseDown { .. });
        let large = std::mem::take(&mut self.large);
        let mut state = std::mem::take(&mut self.large_table);
        let scope = self.scope;
        let name = t("DiskLargeFiles");
        let out =
            ui.table("disk-large", area, name, &columns[..shown], large.len(), &mut state, |ui, row, column, area| {
                let index = large[row];
                let node = tree.node(index);
                match column {
                    0 => self.check(ui, area, tree, index, actions),
                    1 => {
                        let mut area = area;
                        let color = file_color(ui, tree.extension_of(index));
                        swatch(ui, area.cut_left(12.0), color);
                        area.cut_left(8.0);
                        for (icon, text) in marks(&node) {
                            let place = area.cut_right(18.0);
                            ui.icon(place, icon, 12.0, c.text_muted);
                            ui.tooltip(Id::new(text).with(index), place, text);
                        }
                        let mut area = area.inset_xy(0.0, 1.0);
                        ui.label(area.cut_top(17.0), tree.name_of(index), BODY, c.text);
                        ui.label(area, tree.path_below(index, scope), CAPTION, c.text_secondary);
                    }
                    2 => share_bar(ui, area, tree.percent_of(index, scope)),
                    3 => ui.cell_text(area, format_size(node.allocated), Align::End),
                    _ => ui.cell_text(area, format_size(node.size), Align::End),
                }
            });
        self.large = large;
        self.large_table = state;
        let file = |at: Option<usize>| at.and_then(|r| self.large.get(r)).copied();
        if let Some(index) = file(self.large_table.current).filter(|_| out.selection_changed) {
            actions.push(Action::Select(index, false));
            if by_mouse {
                actions.push(Action::Detail(Some(index)));
            }
        }
        actions.extend(file(out.activated).map(|i| Action::Detail(Some(i))));
        actions.extend(file(out.context_menu).map(Action::Menu));
        actions.extend(file(out.toggled).map(|i| Action::Queue(i, !self.queue.contains(&i))));
    }

    fn types_panel(&mut self, ui: &mut Ui<'_>, area: Rect, tree: Option<&DiskScanTree>, actions: &mut Vec<Action>) {
        let c = ui.colors;
        ui.card_filled(area, |ui, mut inside| {
            let mut bar = inside.cut_top(46.0).inset_xy(14.0, 0.0);
            let title = t("DiskFileTypes");
            let place = bar.cut_left(ui.measure(title, &TITLE, 0.0).w + 4.0);
            ui.label(place, title, TITLE, c.text);
            bar.cut_left(8.0);
            let Some(tree) = tree else { return };
            ui.label(bar, tf!("DiskTypesScopeFmt", tree.name_of(self.scope)), SMALL, c.text_secondary);
            let columns = [
                Column::share(t("DiskExtension"), 1.0).min(76.0),
                Column::fixed(t("DiskPercent"), 74.0).min(72.0),
                Column::fixed(t(if self.measure == Measure::Size { "DiskSize" } else { "DiskAllocated" }), 86.0)
                    .min(78.0)
                    .end(),
                Column::fixed(t("DiskFiles"), 70.0).min(66.0).end(),
            ];
            let shown = if inside.w >= 310.0 { 4 } else { 3 };
            let by_mouse = matches!(ui.event(), Event::MouseDown { .. });
            let (types, by_size) = (&self.types, self.measure == Measure::Size);
            let state = &mut self.type_table;
            let out = ui.table(
                "disk-types",
                inside,
                title,
                &columns[..shown],
                types.len(),
                state,
                |ui, row, column, area| {
                    let row = &types[row];
                    match column {
                        0 => {
                            let mut area = area;
                            let color = file_color(ui, &row.extension);
                            swatch(ui, area.cut_left(12.0), color);
                            area.cut_left(6.0);
                            ui.cell_text(area, extension_name(&row.extension), Align::Start);
                        }
                        1 => share_bar(ui, area, row.percent),
                        2 => {
                            ui.cell_text(area, format_size(if by_size { row.size } else { row.allocated }), Align::End)
                        }
                        _ => ui.cell_text(area, number(row.files), Align::End),
                    }
                },
            );
            ui.tooltip("disk-types-hint", rect(inside.x, inside.y, inside.w, 34.0), t("DiskFileTypesHint"));
            let clicked = self.type_table.current.filter(|_| out.selection_changed && by_mouse);
            if let Some(row) = out.activated.filter(|_| !by_mouse).or(clicked).and_then(|r| self.types.get(r)) {
                let same = self.extension.as_ref() == Some(&row.extension);
                actions.push(Action::Extension((!same).then(|| row.extension.clone())));
            }
        });
    }
}

fn issues_dialog(ui: &mut Ui<'_>, tree: &DiskScanTree, actions: &mut Vec<Action>) {
    const LINE: f32 = 40.0;
    let c = ui.colors;
    let mut close = false;
    let escape = ui.modal("disk-issues-dialog", Size { w: 620.0, h: 460.0 }, |ui, mut area| {
        let foot = area.cut_bottom(32.0);
        area.cut_bottom(16.0);
        ui.label(area.cut_top(24.0), t("DiskIssuesTitle"), TITLE, c.text);
        let used = ui.paragraph(area, t("DiskIssuesHint"), BODY, c.text_secondary);
        area.cut_top(used + 4.0);
        area.cut_top(8.0);
        ui.scene.rounded(area, 6.0, c.input, Some((1.0, c.input_border)));
        let list = area.inset(1.0);
        ui.scroll("disk-issues-list", list, |ui, place| {
            let issues = tree.issues();
            let first = ((list.y - place.y).max(0.0) / LINE) as usize;
            let last = first + (list.h / LINE) as usize + 2;
            for (row, issue) in issues.iter().enumerate().take(last).skip(first) {
                let mut line = rect(place.x + 10.0, place.y + row as f32 * LINE + 3.0, place.w - 20.0, LINE - 6.0);
                ui.label(line.cut_top(18.0), issue.path.display().to_string(), BODY, c.text);
                ui.label(line, &issue.reason, SMALL, c.text_secondary);
            }
            issues.len() as f32 * LINE
        });
        close = ui.dialog_buttons(foot, &[RowButton::new("issues-close", t("ShotClose")).primary()]).is_some();
    });
    if close || escape {
        actions.push(Action::Issues(false));
    }
}
