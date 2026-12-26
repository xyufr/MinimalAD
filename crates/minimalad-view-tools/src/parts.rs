//! What the pages have in common.

use minimalad_core::format::{Arg, fill};
use minimalad_core::i18n::{current, t};
use minimalad_core::time::Ticks;
use minimalad_toolkit::widgets::{BODY, SMALL};
use minimalad_toolkit::*;
use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
use windows::Win32::Globalization::{
    DATE_SHORTDATE, GetDateFormatEx, GetTimeFormatEx, TIME_FORMAT_FLAGS, TIME_NOSECONDS,
};
use windows::core::PCWSTR;

pub(crate) const CAPTION: TextStyle = TextStyle::size(11.5);
pub(crate) const FIGURE: TextStyle = TextStyle::size(14.0).weight(600);

windows::core::link!("kernel32.dll" "system" fn FileTimeToSystemTime(file: *const FILETIME, system: *mut SYSTEMTIME) -> i32);
windows::core::link!("kernel32.dll" "system" fn SystemTimeToTzSpecificLocalTime(zone: *const core::ffi::c_void, universal: *const SYSTEMTIME, local: *mut SYSTEMTIME) -> i32);

/// With separators between the thousands.
pub(crate) fn number(value: impl Into<Arg<'static>>) -> String {
    fill("{0:N0}", &[value.into()], current().number_style())
}

pub(crate) fn percent(value: f64) -> String {
    fill("{0:0.0}%", &[Arg::Float(value)], current().number_style())
}

/// Date and time in the time zone and format of this PC.
pub(crate) fn local_time(time: Ticks) -> Option<String> {
    let ticks = (time.0 - Ticks::from_filetime(0).0) as u64;
    let file = FILETIME { dwLowDateTime: ticks as u32, dwHighDateTime: (ticks >> 32) as u32 };
    let (mut utc, mut local) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    let (mut date, mut clock) = ([0u16; 80], [0u16; 80]);
    // SAFETY: all structures live until the calls return, and the slices carry their length.
    unsafe {
        if FileTimeToSystemTime(&file, &mut utc) == 0
            || SystemTimeToTzSpecificLocalTime(std::ptr::null(), &utc, &mut local) == 0
            || GetDateFormatEx(None, DATE_SHORTDATE, Some(&local), None, Some(&mut date), None) == 0
            || GetTimeFormatEx(
                None,
                TIME_FORMAT_FLAGS(TIME_NOSECONDS.0),
                Some(&local),
                PCWSTR::null(),
                Some(&mut clock),
            ) == 0
        {
            return None;
        }
    }
    Some(format!("{} {}", minimalad_win32::from_wide(&date), minimalad_win32::from_wide(&clock)))
}

/// Title and one line of text at the top of a page. Returns the place for buttons on the right.
pub(crate) fn page_header(ui: &mut Ui<'_>, area: &mut Rect, title: &str, text: &str, buttons: f32) -> Rect {
    let c = ui.colors;
    let mut head = area.cut_top(46.0);
    let room = head.cut_right(buttons).cut_top(32.0);
    head.cut_right(12.0);
    let place = head.cut_top(26.0);
    ui.label(place, title, TextStyle::size(20.0).weight(600), c.text);
    ui.label(head, text, BODY, c.text_secondary);
    area.cut_top(12.0);
    room
}

/// The width that `dialog_buttons` needs.
pub(crate) fn buttons_width(ui: &Ui<'_>, buttons: &[widgets::RowButton<'_>]) -> f32 {
    buttons.iter().map(|b| ui.button_width(b.text, b.icon).max(88.0) + 8.0).sum::<f32>() - 8.0
}

/// A bar with its share written on it.
pub(crate) fn share_bar(ui: &mut Ui<'_>, area: Rect, value: f64) {
    let c = ui.colors;
    let bar = rect(area.x, area.y + (area.h - 18.0) / 2.0, area.w, 18.0).snapped(ui.scale);
    ui.scene.rounded(bar, 4.0, c.track.fade(0.6), None);
    let filled = bar.w * (value / 100.0).clamp(0.0, 1.0) as f32;
    if filled >= 1.0 {
        ui.scene.push_clip(rect(bar.x, bar.y, filled, bar.h), 0.0);
        ui.scene.rounded(bar, 4.0, c.accent.fade(if c.dark { 0.65 } else { 0.35 }), None);
        ui.scene.pop_clip();
    }
    ui.label(bar.inset_xy(6.0, 0.0), percent(value), CAPTION.end(), c.text);
}

/// Always the same color for the same extension.
pub(crate) fn file_color(ui: &Ui<'_>, extension: &str) -> Color {
    let c = &ui.colors;
    // Fewer of the usual extensions share a color with 17 than with 18.
    let count = c.series.len();
    let index = minimalad_disk::extension_color(extension, count * 3 - 1);
    let color = c.series[index % count];
    match index / count {
        0 => color,
        1 => color.mix(c.card, 0.4),
        _ => color.mix(c.text, 0.4),
    }
}

pub(crate) fn swatch(ui: &mut Ui<'_>, area: Rect, color: Color) {
    let place = area.centered(10.0, 10.0).snapped(ui.scale);
    ui.scene.rounded(place, 2.5, color, None);
}

/// Covers a page that cannot be used right now, and says why. Returns the clicked button.
pub(crate) fn busy(
    ui: &mut Ui<'_>,
    area: Rect,
    text: &str,
    detail: &str,
    paused: bool,
    buttons: &[(&'static str, &str, bool)],
) -> Option<&'static str> {
    let c = ui.colors;
    ui.scene.fill(area, c.background.fade(0.72));
    let wrapped = BODY.weight(600).wrapped().center();
    let width = area.w.min(440.0) - 16.0;
    let text_height = ui.measure(text, &wrapped, width - 48.0).h;
    let foot = if buttons.is_empty() { 0.0 } else { 48.0 };
    let height = 48.0 + 34.0 + 12.0 + text_height + 4.0 + 18.0 + foot;
    let mut inside = ui.card(area.centered(width, height), 24.0);
    let mark = inside.cut_top(34.0).centered(34.0, 34.0);
    if paused {
        ui.scene.ellipse(mark, c.neutral, None);
        ui.icon(mark, icons::PAUSE, 15.0, c.neutral_text);
    } else {
        ui.spinner(mark);
    }
    inside.cut_top(12.0);
    let place = inside.cut_top(text_height);
    ui.label(place, text, wrapped, c.text);
    inside.cut_top(4.0);
    let place = inside.cut_top(18.0);
    ui.label(place, detail, SMALL.center(), c.text_secondary);
    if buttons.is_empty() {
        return None;
    }
    let widths: Vec<f32> = buttons.iter().map(|(_, text, _)| ui.button_width(text, None).max(88.0)).collect();
    let total = widths.iter().sum::<f32>() + 8.0 * (buttons.len() - 1) as f32;
    let mut row = inside.cut_bottom(32.0).centered(total, 32.0);
    let mut clicked = None;
    for ((id, text, enabled), width) in buttons.iter().zip(widths) {
        let place = row.cut_left(width);
        row.cut_left(8.0);
        if ui.enabled(*enabled, |ui| ui.button(*id, place, None, text, ButtonKind::Secondary)).clicked {
            clicked = Some(*id);
        }
    }
    clicked
}

/// The first line of the question becomes the title.
pub(crate) fn delete_prompt(question: &str, yes: &str) -> Prompt {
    let (title, text) = question.split_once("\n\n").unwrap_or((question, ""));
    Prompt::confirm(title, text, yes, t("RecordCancel")).destructive()
}
