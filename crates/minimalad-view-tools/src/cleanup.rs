//! The cleanup page. Opening it does nothing: the user starts the scan, and files are deleted only after the user
//! selects categories and confirms.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use minimalad_cleanup::*;
use minimalad_core::i18n::t;
use minimalad_core::tf;
use minimalad_toolkit::ui::NodeInfo;
use minimalad_toolkit::widgets::{BODY, SMALL, TITLE};
use minimalad_toolkit::window::Page;
use minimalad_toolkit::{ButtonKind, Flow, Id, Prompt, Rect, Role, Task, TextStyle, Ui, icons, rect};

use crate::ToolsHost;
use crate::parts::*;

/// Scans or cleans. The same as [`minimalad_cleanup::run`], unless a test or an example stands in for it.
pub type RunCleanup = Arc<
    dyn Fn(Action, bool, &[CleanupCategory], &mut dyn FnMut(&CleanupResult), &AtomicBool) -> Vec<CleanupResult>
        + Send
        + Sync,
>;

struct Outcome {
    /// Empty after a scan.
    cleaned: Vec<CleanupResult>,
    scanned: Vec<CleanupResult>,
}

struct Work {
    action: Action,
    cancel: Arc<AtomicBool>,
    /// The latest result, and what is being done with it.
    progress: Arc<Mutex<Option<(Action, CleanupResult)>>>,
    task: Task<Outcome>,
}

pub struct CleanupPage {
    host: ToolsHost,
    run: RunCleanup,
    found: HashMap<CleanupCategory, CleanupResult>,
    selected: HashSet<CleanupCategory>,
    /// The categories whose folders are shown.
    open: HashSet<CleanupCategory>,
    done: Option<Vec<CleanupResult>>,
    /// The user asked to look again, with F5 or the button in the title bar.
    wants_scan: bool,
    work: Option<Work>,
    question: Option<(Prompt, Vec<CleanupCategory>)>,
}

impl CleanupPage {
    pub fn new(host: ToolsHost) -> Self {
        Self::with(host, Arc::new(minimalad_cleanup::run))
    }

    pub fn with(host: ToolsHost, run: RunCleanup) -> Self {
        Self {
            host,
            run,
            found: HashMap::new(),
            selected: CleanupCategory::ALL.into_iter().filter(|c| c.selected_by_default()).collect(),
            open: HashSet::new(),
            done: None,
            wants_scan: false,
            work: None,
            question: None,
        }
    }

    fn to_clean(&self) -> Vec<CleanupCategory> {
        let wanted = |c: &CleanupCategory| self.selected.contains(c) && is_cleanable(self.found.get(c));
        CleanupCategory::ALL.into_iter().filter(wanted).collect()
    }

    fn start(&mut self, ui: &Ui<'_>, action: Action, elevate: bool, categories: Vec<CleanupCategory>) {
        if self.work.is_some() {
            return;
        }
        let mut work = Work { action, cancel: Arc::default(), progress: Arc::default(), task: Task::default() };
        let (run, cancel, progress, waker) =
            (self.run.clone(), work.cancel.clone(), work.progress.clone(), ui.waker().clone());
        work.task.start(ui.waker(), move || {
            let go = |action, elevate| {
                let mut report = |result: &CleanupResult| {
                    *progress.lock().unwrap_or_else(PoisonError::into_inner) = Some((action, *result));
                    waker.wake();
                };
                run(action, elevate, &categories, &mut report, &cancel)
            };
            if action == Action::Scan {
                return Outcome { cleaned: Vec::new(), scanned: go(Action::Scan, elevate) };
            }
            let cleaned = go(Action::Clean, elevate);
            if cleaned.iter().any(|r| r.status == CleanupStatus::Declined) {
                return Outcome { cleaned, scanned: Vec::new() };
            }
            // Stopping ends the cleaning, not the look at what is left.
            cancel.store(false, Ordering::Relaxed);
            // Read again what is left, instead of guessing.
            Outcome { cleaned, scanned: go(Action::Scan, false) }
        });
        self.work = Some(work);
    }

    fn finish(&mut self, action: Action, outcome: Outcome) {
        let Outcome { cleaned, scanned } = outcome;
        if action == Action::Clean {
            if cleaned.iter().any(|r| r.status == CleanupStatus::Declined) {
                self.host.say(t("CleanupDeclined"));
                return;
            }
            for result in &cleaned {
                self.found.remove(&result.category);
            }
            self.found.extend(scanned.iter().map(|r| (r.category, *r)));
            self.host.say(total_text(&cleaned));
            self.done = Some(cleaned);
            return;
        }
        for result in &scanned {
            // Without a complete scan, the earlier numbers are still the best ones.
            if !matches!(result.status, CleanupStatus::Cancelled | CleanupStatus::Declined)
                || !self.found.contains_key(&result.category)
            {
                self.found.insert(result.category, *result);
            }
        }
        let any = |status| scanned.iter().any(|r| r.status == status);
        self.host.say(t(if any(CleanupStatus::Declined) {
            "CleanupScanDeclined"
        } else if any(CleanupStatus::Cancelled) {
            "CleanupScanCancelled"
        } else {
            "CleanupScanDone"
        }));
    }

    fn summary(&self) -> String {
        let bytes = |results: &mut dyn Iterator<Item = &CleanupResult>| format_size(results.map(|r| r.bytes).sum());
        let found = bytes(&mut self.found.values().filter(|r| r.status == CleanupStatus::Done));
        let chosen = self.to_clean();
        if self.found.is_empty() {
            if self.work.is_none() { t("CleanupNotScanned").into() } else { String::new() }
        } else if !self.found.values().any(|r| is_cleanable(Some(r))) {
            t("CleanupNothing").into()
        } else if chosen.is_empty() {
            tf!("CleanupFoundFmt", found)
        } else {
            let selected = bytes(&mut chosen.iter().filter_map(|c| self.found.get(c)));
            tf!("CleanupSummaryFmt", chosen.len(), selected, found)
        }
    }

    fn row(&mut self, ui: &mut Ui<'_>, area: Rect, category: CleanupCategory) -> f32 {
        let c = ui.colors;
        let found = self.found.get(&category).copied();
        let known = found.filter(|r| r.status == CleanupStatus::Done);
        let can_select = is_cleanable(found.as_ref());
        let notes = found.as_ref().map(describe_kept).unwrap_or_default();
        let is_open = self.open.contains(&category);
        let places = if is_open { places(category) } else { String::new() };

        let mut inside = area.inset(16.0);
        inside.h = f32::MAX;
        let mut numbers = inside.cut_right(110.0);
        inside.cut_right(12.0);
        let text_x = inside.x + 30.0;
        let text_width = inside.w - 30.0;
        // The background has to be drawn before the text, so the height comes first.
        let wrapped = BODY.wrapped();
        let small = SMALL.wrapped();
        let description = ui.measure(category.description(), &wrapped, text_width).h;
        let notes_height = if notes.is_empty() { 0.0 } else { ui.measure(&notes, &small, text_width).h + 6.0 };
        let places_height = if is_open { ui.measure(&places, &small, text_width).h + 6.0 } else { 0.0 };
        let height = 16.0 + 24.0 + description + notes_height + places_height + 6.0 + 24.0 + 12.0;
        ui.card(rect(area.x, area.y, area.w, height), 0.0);

        let line = inside.cut_top(24.0);
        let mut on = can_select && self.selected.contains(&category);
        let badge = category.needs_admin().then(|| t("CleanupAdminLabel"));
        let badge_width = badge.map_or(0.0, |b| ui.measure(b, &SMALL, 0.0).w + 28.0);
        ui.enabled(can_select, |ui| {
            let place = rect(line.x, line.y, 22.0, line.h);
            let name = tf!("CleanupSelectFmt", category.name());
            if ui.check_box_named(Id::from(("clean", category as usize)), place, &mut on, "", &name) {
                if on {
                    self.selected.insert(category)
                } else {
                    self.selected.remove(&category)
                };
            }
        });
        let title = BODY.weight(600);
        let name_width = ui.measure(category.name(), &title, 0.0).w.min(text_width - badge_width) + 1.0;
        ui.label(rect(text_x, line.y, name_width, line.h), category.name(), title, c.text);
        if let Some(badge) = badge {
            ui.badge(
                rect(text_x + name_width + 10.0, line.y + 2.0, badge_width, 20.0),
                badge,
                c.neutral,
                c.neutral_text,
            );
        }
        let mut text = rect(text_x, inside.y, text_width, f32::MAX);
        let used = ui.paragraph(text, category.description(), BODY, c.text_secondary);
        text.cut_top(used);
        if !notes.is_empty() {
            text.cut_top(6.0);
            let used = ui.paragraph(text, &notes, SMALL, if known.is_some() { c.text_muted } else { c.warn_text });
            text.cut_top(used);
        }
        if is_open {
            text.cut_top(6.0);
            let used = ui.paragraph(text, &places, SMALL, c.text);
            text.cut_top(used);
        }
        text.cut_top(6.0);
        let link = t("CleanupPlaces");
        let place = rect(text.x, text.y, ui.measure(link, &SMALL, 0.0).w + 20.0, 24.0);
        let id = Id::from(("places", category as usize));
        let info = NodeInfo::new(Role::Button, link);
        let response = ui.interact(id, place, info);
        let icon = if is_open { icons::CHEVRON_DOWN } else { icons::CHEVRON_RIGHT };
        let mut shown = place;
        ui.icon(shown.cut_left(12.0), icon, 8.0, c.accent_text);
        shown.cut_left(6.0);
        ui.label(shown, link, SMALL, c.accent_text);
        ui.focus_ring(&response, 4.0);
        if response.clicked && !self.open.remove(&category) {
            self.open.insert(category);
        }

        let size = known.map_or("-".to_owned(), |r| format_size(r.bytes));
        ui.label(numbers.cut_top(24.0), size, TextStyle::size(16.0).weight(600).end(), c.text);
        if let Some(result) = known {
            ui.label(numbers.cut_top(18.0), tf!("CleanupFilesFmt", result.files), SMALL.end(), c.text_secondary);
        }
        height
    }

    fn list(&mut self, ui: &mut Ui<'_>, area: Rect) {
        let c = ui.colors;
        ui.scroll("cleanup-list", area, |ui, place| {
            let mut y = place.y;
            if let Some(done) = &self.done {
                let lines: Vec<String> =
                    std::iter::once(total_text(done)).chain(done.iter().map(describe_cleaned)).collect();
                let text = lines.join("\n");
                let width = place.w - 32.0;
                let height = ui.measure(&text, &BODY.wrapped(), width).h + 58.0;
                let mut inside = ui.card(rect(place.x, y, place.w, height), 16.0);
                let mut head = inside.cut_top(26.0);
                let trouble = done.iter().any(|r| r.status != CleanupStatus::Done);
                let (icon, color) = if trouble { (icons::WARNING, c.warn_text) } else { (icons::COMPLETED, c.ok_text) };
                ui.icon(head.cut_left(18.0), icon, 16.0, color);
                head.cut_left(8.0);
                ui.label(head, t("CleanupResults"), TITLE, c.text);
                ui.paragraph(inside, &text, BODY, c.text);
                y += height + 12.0;
            }
            let mut any = false;
            for category in CleanupCategory::ALL {
                // Categories with nothing to clean are left out. Those not scanned yet, or with a problem, are shown.
                let nothing = |r: &CleanupResult| r.status == CleanupStatus::Done && r.files == 0;
                if self.found.get(&category).is_some_and(nothing) {
                    continue;
                }
                any = true;
                y += self.row(ui, rect(place.x, y, place.w, 0.0), category) + 12.0;
            }
            if !any && self.work.is_none() {
                ui.empty_state(rect(place.x, y, place.w, 200.0), icons::COMPLETED, t("CleanupNothing"));
                y += 200.0;
            }
            y - place.y
        });
    }
}

impl Page for CleanupPage {
    /// Takes over finished work, also while another page is in view.
    fn wake(&mut self) {
        let finished = self.work.as_mut().and_then(|w| Some((w.action, w.task.poll()?)));
        if let Some((action, outcome)) = finished {
            self.work = None;
            self.finish(action, outcome);
        }
    }

    fn refresh(&mut self) {
        self.wants_scan = true;
    }

    fn ui(&mut self, ui: &mut Ui<'_>, area: Rect) {
        self.wake();
        if self.work.is_none() && self.wants_scan {
            self.wants_scan = false;
            self.start(ui, Action::Scan, false, CleanupCategory::ALL.into());
        }

        let c = ui.colors;
        let mut area = area;
        let is_busy = self.work.is_some();
        let chosen = self.to_clean();
        let clean = t("CleanupClean");
        let width = ui.button_width(clean, Some(icons::TRASH));
        let place = page_header(ui, &mut area, t("CleanupTitle"), t("CleanupIntro"), width);
        let clicked = ui.enabled(!is_busy && !chosen.is_empty(), |ui| {
            ui.button("cleanup-clean", place, Some(icons::TRASH), clean, ButtonKind::Primary).clicked
        });
        if clicked {
            let prompt = delete_prompt(&confirmation_text(&chosen, &self.found), t("CleanupDelete"));
            self.question = Some((prompt, chosen));
        }

        let needs_admin = self.found.values().any(|r| r.status == CleanupStatus::NeedsAdmin);
        let mut row = area;
        // Until there is a result, scanning is the only thing to do here.
        let (scan, scan_kind) = if self.found.is_empty() {
            ("ToolsStartScan", ButtonKind::Primary)
        } else {
            ("CleanupScan", ButtonKind::Secondary)
        };
        let buttons = [
            ("cleanup-scan", scan, scan_kind, !is_busy),
            ("cleanup-admin", "CleanupAdminScan", ButtonKind::Secondary, !is_busy && needs_admin),
        ];
        let mut flow = Flow::new(row, 8.0);
        let mut clicks = [false; 2];
        let icon = [icons::REFRESH, icons::ADMIN];
        for (index, (id, key, kind, enabled)) in buttons.into_iter().enumerate() {
            let place = flow.place(ui.button_width(t(key), Some(icon[index])), 32.0);
            clicks[index] = ui.enabled(enabled, |ui| ui.button(id, place, Some(icon[index]), t(key), kind)).clicked;
            if index == 1 {
                ui.tooltip("cleanup-admin-hint", place, t("CleanupAdminScanHint"));
            }
        }
        row.cut_top(flow.height() + 10.0);
        if clicks[0] {
            self.start(ui, Action::Scan, false, CleanupCategory::ALL.into());
        } else if clicks[1] {
            // The administrator scan only fills the gaps.
            let categories = CleanupCategory::ALL.into_iter().filter(|c| c.needs_admin()).collect();
            self.start(ui, Action::Scan, true, categories);
        }

        let used = ui.paragraph(row, t("CleanupDesc"), SMALL, c.text_secondary);
        row.cut_top(used + 8.0);
        let summary = self.summary();
        ui.label(row.cut_top(22.0), &summary, BODY.weight(600), c.text);
        row.cut_top(8.0);
        ui.enabled(!is_busy, |ui| self.list(ui, row));

        if let Some(work) = &self.work {
            let progress = *work.progress.lock().unwrap_or_else(PoisonError::into_inner);
            let (text, detail) = match progress {
                Some((action, r)) => {
                    let key = if action == Action::Clean { "CleanupCleaningFmt" } else { "CleanupScanningFmt" };
                    let text = tf!(key, r.category.name(), format_size(r.bytes), r.files);
                    text.split_once('\n').map_or((text.clone(), String::new()), |(a, b)| (a.into(), b.into()))
                }
                None if work.action == Action::Clean => (t("CleanupCleaning").into(), String::new()),
                None => (t("CleanupScanning").into(), String::new()),
            };
            let can_stop = !work.cancel.load(Ordering::Relaxed);
            let buttons = [("cleanup-stop", t("CleanupCancel"), can_stop)];
            if busy(ui, row, &text, &detail, false, &buttons).is_some() {
                work.cancel.store(true, Ordering::Relaxed);
            }
        }
        if let Some((prompt, _)) = &self.question
            && let Some(answer) = ui.prompt("cleanup-question", prompt)
            && let Some((_, categories)) = self.question.take()
            && answer == 0
        {
            self.done = None;
            self.start(ui, Action::Clean, true, categories);
        }
    }

    fn is_busy(&self) -> bool {
        self.work.as_ref().is_some_and(|w| w.action == Action::Clean)
    }
}
