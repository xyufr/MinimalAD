//! Numbers and times as the user reads them.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use minimalad_core::i18n::{Language, current, t};
use minimalad_core::tf;
use minimalad_recording::Stats;
use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
use windows::Win32::Globalization::*;
use windows::core::{BOOL, PCWSTR, w};

// Their module is not among the features of `windows` that this workspace shares.
windows::core::link!("kernel32.dll" "system" fn FileTimeToSystemTime(file: *const FILETIME, system: *mut SYSTEMTIME) -> BOOL);
windows::core::link!("kernel32.dll" "system" fn SystemTimeToTzSpecificLocalTime(zone: *const core::ffi::c_void, utc: *const SYSTEMTIME, local: *mut SYSTEMTIME) -> BOOL);

/// `mm:ss`, or `h:mm:ss` from one hour on.
pub fn clock(time: Duration) -> String {
    let s = time.as_secs();
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{:02}:{:02}", s / 60, s % 60)
    }
}

pub fn size(bytes: u64) -> String {
    const MB: f64 = 1024.0 * 1024.0;
    let mb = bytes as f64 / MB;
    if mb >= 1024.0 { tf!("RecUiGbFmt", mb / 1024.0) } else { tf!("RecUiMbFmt", mb) }
}

/// The live line under the clock. Parts that are not known yet are left out.
pub fn statistics(stats: &Stats) -> String {
    let Some(encoder) = &stats.encoder else { return t("RecUiPreparing").into() };
    let kind = t(if stats.is_hardware { "RecUiHardware" } else { "RecUiSoftware" });
    let mut line = tf!("RecUiFramesFmt", stats.frames_written, stats.frames_dropped);
    if let Some(bytes) = stats.file_size {
        line += " · ";
        line += &size(bytes);
    }
    line + " · " + kind + " · " + encoder
}

/// Date and time in the short form of the chosen language.
pub fn date(time: SystemTime) -> String {
    let locale = match current() {
        Language::English => w!("en-US"),
        Language::French => w!("fr-FR"),
        Language::Chinese => w!("zh-CN"),
    };
    local_time(time).map(|local| format_date(&local, locale, 0)).unwrap_or_else(|| t("RecUiNoValue").into())
}

fn local_time(time: SystemTime) -> Option<SYSTEMTIME> {
    // From 1601 to 1970.
    const TO_UNIX: u64 = 116_444_736_000_000_000;
    let ticks = (time.duration_since(UNIX_EPOCH).ok()?.as_nanos() / 100) as u64 + TO_UNIX;
    let file = FILETIME { dwLowDateTime: ticks as u32, dwHighDateTime: (ticks >> 32) as u32 };
    let (mut utc, mut local) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    // SAFETY: all pointers are valid during the calls.
    unsafe {
        FileTimeToSystemTime(&file, &mut utc).ok().ok()?;
        SystemTimeToTzSpecificLocalTime(std::ptr::null(), &utc, &mut local).ok().ok()?;
    }
    Some(local)
}

/// `flags` is 0 to respect the formats the user chose in Windows, or `LOCALE_NOUSEROVERRIDE`.
fn format_date(time: &SYSTEMTIME, locale: PCWSTR, flags: u32) -> String {
    let (mut day, mut hour) = ([0u16; 80], [0u16; 80]);
    // SAFETY: the buffers are passed with their size; the results count the final null.
    let (days, hours) = unsafe {
        (
            GetDateFormatEx(
                locale,
                ENUM_DATE_FORMATS_FLAGS(DATE_SHORTDATE.0 | flags),
                Some(time),
                PCWSTR::null(),
                Some(&mut day),
                PCWSTR::null(),
            ),
            GetTimeFormatEx(
                locale,
                TIME_FORMAT_FLAGS(TIME_NOSECONDS.0 | flags),
                Some(time),
                PCWSTR::null(),
                Some(&mut hour),
            ),
        )
    };
    let text = |buffer: &[u16], length: i32| String::from_utf16_lossy(&buffer[..(length - 1).max(0) as usize]);
    format!("{} {}", text(&day, days), text(&hour, hours))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_and_sizes() {
        assert_eq!(clock(Duration::from_millis(59_999)), "00:59");
        assert_eq!(clock(Duration::from_secs(61)), "01:01");
        assert_eq!(clock(Duration::from_secs(3 * 3600 + 62)), "3:01:02");
        assert_eq!(size(1024 * 1024 * 3 / 2), "1.5 MB");
        assert_eq!(size(5 << 30), "5.00 GB");
    }

    #[test]
    fn dates_follow_the_language() {
        let day = SYSTEMTIME { wYear: 2026, wMonth: 3, wDay: 9, wHour: 14, wMinute: 5, ..Default::default() };
        assert_eq!(format_date(&day, w!("en-US"), LOCALE_NOUSEROVERRIDE).replace('\u{202f}', " "), "3/9/2026 2:05 PM");
        assert_eq!(format_date(&day, w!("fr-FR"), LOCALE_NOUSEROVERRIDE), "09/03/2026 14:05");
        assert_eq!(format_date(&day, w!("zh-CN"), LOCALE_NOUSEROVERRIDE), "2026/3/9 14:05");
        assert!(local_time(SystemTime::now()).unwrap().wYear >= 2026);
    }

    #[test]
    fn statistics_say_only_what_is_known() {
        let mut stats = Stats::default();
        assert_eq!(statistics(&stats), t("RecUiPreparing"));
        stats.encoder = Some("H264 Encoder MFT".into());
        stats.frames_written = 1200;
        assert_eq!(statistics(&stats), "1,200 frames, 0 dropped · Processor · H264 Encoder MFT");
        stats.is_hardware = true;
        stats.file_size = Some(1024 * 1024);
        assert_eq!(statistics(&stats), "1,200 frames, 0 dropped · 1.0 MB · Graphics card · H264 Encoder MFT");
    }
}
