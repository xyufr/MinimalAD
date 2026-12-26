//! What the page says about results, in the current language.

use std::collections::HashMap;

use minimalad_core::format::{Arg, fill};
use minimalad_core::i18n::{current, list_separator, t};
use minimalad_core::tf;
use minimalad_win32::process::is_elevated;

use crate::catalog::roots;
use crate::model::{CleanupCategory, CleanupResult, CleanupStatus};

impl CleanupCategory {
    pub fn name(self) -> &'static str {
        t(&format!("CleanupName_{}", self.id()))
    }

    pub fn description(self) -> &'static str {
        t(&format!("CleanupDesc_{}", self.id()))
    }
}

impl CleanupStatus {
    /// `None` when there is nothing to explain.
    pub fn text(self) -> Option<&'static str> {
        Some(t(match self {
            CleanupStatus::Done => return None,
            CleanupStatus::NeedsAdmin => "CleanupStatus_NeedsAdmin",
            CleanupStatus::WaitingForRestart => "CleanupStatus_WaitingForRestart",
            CleanupStatus::Cancelled => "CleanupStatus_Cancelled",
            CleanupStatus::Declined => "CleanupStatus_Declined",
            CleanupStatus::Failed => "CleanupStatus_Failed",
        }))
    }
}

/// `12.3 MB`, with the units of the current language.
pub fn format_size(bytes: u64) -> String {
    let units: Vec<&str> = t("CleanupUnits").split(',').collect();
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < units.len() {
        value /= 1024.0;
        unit += 1;
    }
    let template = if unit < 2 { "{0:0} {1}" } else { "{0:0.0} {1}" };
    fill(template, &[Arg::Float(value), units[unit].into()], current().number_style())
}

/// Whether a scan found something to delete.
pub fn is_cleanable(result: Option<&CleanupResult>) -> bool {
    result.is_some_and(|r| r.status == CleanupStatus::Done && r.files > 0)
}

/// The folders of a category, one per line, or the text for all drives.
pub fn places(category: CleanupCategory) -> String {
    let places: Vec<String> = roots(category)
        .unwrap_or_default()
        .iter()
        .map(|r| match r.pattern {
            "*" => r.path.display().to_string(),
            pattern => r.path.join(pattern).display().to_string(),
        })
        .collect();
    if category == CleanupCategory::RecycleBin { t("CleanupAllDrives").into() } else { places.join("\n") }
}

/// What went wrong, if anything, and which files are kept for what reason. Can be empty.
pub fn describe_kept(result: &CleanupResult) -> String {
    let counts = [
        ("CleanupKeptRecentFmt", result.recent),
        ("CleanupKeptInUseFmt", result.in_use),
        ("CleanupKeptDeniedFmt", result.denied),
        ("CleanupKeptLinksFmt", result.links),
    ];
    let kept = counts.into_iter().filter(|(_, count)| *count > 0).map(|(key, count)| tf!(key, count));
    result.status.text().map(str::to_owned).into_iter().chain(kept).collect::<Vec<_>>().join(list_separator())
}

pub fn describe_cleaned(result: &CleanupResult) -> String {
    let text = tf!("CleanupDoneLineFmt", result.category.name(), format_size(result.bytes), result.files);
    let kept = describe_kept(result);
    if kept.is_empty() { text } else { format!("{text} {kept}") }
}

/// The summary after cleaning.
pub fn total_text(results: &[CleanupResult]) -> String {
    let stopped = results.iter().any(|r| r.status == CleanupStatus::Cancelled);
    let sum = |value: fn(&CleanupResult) -> u64| results.iter().map(value).sum::<u64>();
    tf!(
        if stopped { "CleanupStoppedFmt" } else { "CleanupDoneFmt" },
        format_size(sum(|r| r.bytes)),
        sum(|r| r.files),
        sum(CleanupResult::kept),
    )
}

/// The question to ask before [`Action::Clean`](crate::Action::Clean), with what the last scan found.
pub fn confirmation_text(categories: &[CleanupCategory], found: &HashMap<CleanupCategory, CleanupResult>) -> String {
    let results = || categories.iter().filter_map(|c| found.get(c));
    let lines: Vec<String> =
        results().map(|r| tf!("CleanupConfirmLineFmt", r.category.name(), format_size(r.bytes), r.files)).collect();
    let mut text = tf!("CleanupConfirmFmt", lines.join("\n"), format_size(results().map(|r| r.bytes).sum()));
    for category in categories.iter().filter(|c| !c.selected_by_default()) {
        let warning = t(&format!("CleanupWarning_{}", category.id()));
        text += &format!("\n\n{}: {warning}", category.name());
    }
    if categories.iter().any(|c| c.needs_admin()) && !is_elevated() {
        text += "\n\n";
        text += t("CleanupConfirmAdmin");
    }
    text
}
