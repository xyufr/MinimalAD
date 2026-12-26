//! Numbers and times in the language of the UI, shared by the panel, the settings and the overlay.

use minimalad_core::format::{Arg, fill};
use minimalad_core::i18n::{self, Language};
use minimalad_core::time::{Calendar, Ticks};
use minimalad_toolkit::Color;
use windows::Win32::Foundation::SYSTEMTIME;

/// What the UI shows for a value nobody measured. The same in all three languages, as in the C# version.
pub const MISSING: &str = "N/A";

pub fn number(value: f64, decimals: usize) -> String {
    let template = ["{0:0}", "{0:0.0}", "{0:0.00}", "{0:0.000}"][decimals.min(3)];
    fill(template, &[Arg::Float(value)], i18n::current().number_style())
}

/// `12.3%`, in French `12,3 %`.
pub fn percent(value: f64, decimals: usize) -> String {
    let space = if i18n::current() == Language::French { "\u{202f}" } else { "" };
    format!("{}{space}%", number(value, decimals))
}

pub fn or_missing<T>(value: Option<T>, text: impl FnOnce(T) -> String) -> String {
    value.map_or_else(|| MISSING.to_owned(), text)
}

pub fn celsius(value: Option<f64>) -> String {
    or_missing(value, |v| format!("{}\u{202f}°C", number(v, 0)))
}

const KB: f64 = 1024.0;
const MB: f64 = KB * KB;
const GB: f64 = MB * KB;

/// The language's name for bytes (0), kilobytes (1), megabytes (2) or gigabytes (3): "Mo" in French.
fn unit(power: usize) -> &'static str {
    i18n::t("CleanupUnits").split(',').nth(power).unwrap_or_default()
}

/// Memory of a process: megabytes, and gigabytes when it is a lot.
pub fn megabytes(value: f64) -> String {
    if value >= 10_000.0 { gigabytes(value / 1024.0) } else { format!("{}\u{a0}{}", number(value, 1), unit(2)) }
}

pub fn gigabytes(value: f64) -> String {
    format!("{}\u{a0}{}", number(value, 1), unit(3))
}

/// `397/1976 MB`, short because it shares a line with the temperature.
pub fn megabytes_of(used: f64, total: f64) -> String {
    format!("{}/{}\u{a0}{}", number(used, 0), number(total, 0), unit(2))
}

/// `12.3 MB/s`, in French `12,3 Mo/s`.
pub fn rate(bytes_per_second: f64) -> String {
    let (value, decimals, power) = match bytes_per_second {
        v if v >= GB => (v / GB, 1, 3),
        v if v >= MB => (v / MB, 1, 2),
        v if v >= KB => (v / KB, 0, 1),
        v => (v.max(0.0), 0, 0),
    };
    format!("{}\u{a0}{}/s", number(value, decimals), unit(power))
}

windows::core::link!("kernel32.dll" "system" fn SystemTimeToTzSpecificLocalTime(zone: *const core::ffi::c_void, universal: *const SYSTEMTIME, local: *mut SYSTEMTIME) -> i32);

/// Wall clock time on this PC, with the daylight saving rules of that day.
pub fn local(time: Ticks) -> Calendar {
    let c = time.calendar();
    let utc = SYSTEMTIME {
        wYear: c.year as u16,
        wMonth: c.month as u16,
        wDayOfWeek: 0,
        wDay: c.day as u16,
        wHour: c.hour as u16,
        wMinute: c.minute as u16,
        wSecond: c.second as u16,
        wMilliseconds: 0,
    };
    let mut local = SYSTEMTIME::default();
    // SAFETY: both structures are valid; no zone means the current one.
    if unsafe { SystemTimeToTzSpecificLocalTime(std::ptr::null(), &utc, &mut local) } == 0 {
        return c;
    }
    Calendar {
        year: local.wYear.into(),
        month: local.wMonth.into(),
        day: local.wDay.into(),
        hour: local.wHour.into(),
        minute: local.wMinute.into(),
        second: local.wSecond.into(),
        fraction: c.fraction,
    }
}

pub fn clock(time: Ticks) -> String {
    let c = local(time);
    format!("{:02}:{:02}:{:02}", c.hour, c.minute, c.second)
}

pub fn date_time(time: Ticks) -> String {
    let c = local(time);
    format!("{:04}-{:02}-{:02} {}", c.year, c.month, c.day, clock(time))
}

/// For file names: `20260131-154502`.
pub fn file_stamp(time: Ticks) -> String {
    let c = local(time);
    format!("{:04}{:02}{:02}-{:02}{:02}{:02}", c.year, c.month, c.day, c.hour, c.minute, c.second)
}

/// The user may choose any color for a level, also yellow on white. Text gets a darker or lighter shade of it that
/// can be read; bars and lines keep the exact color.
pub fn legible(color: Color, background: Color) -> Color {
    let goal = if background.luminance() > 0.4 { Color::BLACK } else { Color::WHITE };
    (0..=10).map(|step| color.mix(goal, step as f32 / 10.0)).find(|c| c.contrast(background) >= 4.5).unwrap_or(goal)
}

/// One field of a CSV file.
pub fn csv_field(text: &str) -> String {
    // A spreadsheet would run a name that starts like a formula.
    let guard = if text.starts_with(['=', '+', '-', '@', '\t', '\r']) { "'" } else { "" };
    if guard.is_empty() && !text.contains(['"', ',', ';', '\n', '\r']) {
        return text.to_owned();
    }
    format!("\"{guard}{}\"", text.replace('"', "\"\""))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colors_become_readable_and_keep_their_hue_when_they_already_are() {
        let yellow = Color::rgb(0xEAB308);
        for background in [Color::WHITE, Color::rgb(0xFFFCF4), Color::rgb(0x1F242D)] {
            assert!(legible(yellow, background).contrast(background) >= 4.5);
        }
        assert_eq!(legible(yellow, Color::rgb(0x1F242D)), yellow);
    }

    #[test]
    fn units_have_a_space_that_does_not_break() {
        let texts = [rate(500.0), rate(192.0 * KB), rate(1.5 * MB), rate(3.0 * GB), megabytes(12.34), gigabytes(9.5)];
        let expected = ["500 B/s", "192 KB/s", "1.5 MB/s", "3.0 GB/s", "12.3 MB", "9.5 GB"];
        assert_eq!(texts, expected.map(|e| e.replace(' ', "\u{a0}")));
    }

    #[test]
    fn csv_fields_cannot_break_out() {
        assert_eq!(csv_field("a.exe"), "a.exe");
        assert_eq!(csv_field("a,\"b\""), "\"a,\"\"b\"\"\"");
        assert_eq!(csv_field("=1+1"), "\"'=1+1\"");
    }

    #[test]
    fn local_time_differs_by_whole_quarter_hours() {
        let now = Ticks::parse_iso("2026-07-01T12:34:56Z").unwrap();
        let shift = Ticks::from_calendar(local(now)).seconds_since(now);
        assert!(shift.abs() <= 14.0 * 3600.0 && shift % 900.0 == 0.0, "{shift}");
    }
}
