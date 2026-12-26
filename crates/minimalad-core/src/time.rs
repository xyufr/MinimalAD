//! UTC time as .NET ticks and ISO 8601 text, the formats the C# version wrote to its files.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const TICKS_PER_SECOND: i64 = 10_000_000;
/// Ticks from 0001-01-01 to 1970-01-01.
const UNIX_EPOCH_TICKS: i64 = 621_355_968_000_000_000;
/// Ticks from 0001-01-01 to 1601-01-01, where Windows FILETIME starts.
const FILETIME_EPOCH_TICKS: i64 = 504_911_232_000_000_000;

/// .NET `DateTime` ticks (100 ns since 0001-01-01), in UTC.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Ticks(pub i64);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Calendar {
    pub year: i32,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
    /// Fraction of a second in ticks.
    pub fraction: u32,
}

impl Ticks {
    pub fn now() -> Self {
        Self::from_system(SystemTime::now())
    }

    pub fn from_system(time: SystemTime) -> Self {
        match time.duration_since(UNIX_EPOCH) {
            Ok(after) => Ticks(UNIX_EPOCH_TICKS + (after.as_nanos() / 100) as i64),
            Err(before) => Ticks(UNIX_EPOCH_TICKS - (before.duration().as_nanos() / 100) as i64),
        }
    }

    pub fn from_filetime(filetime: u64) -> Self {
        Ticks(FILETIME_EPOCH_TICKS + filetime as i64)
    }

    pub fn unix_seconds(self) -> i64 {
        (self.0 - UNIX_EPOCH_TICKS).div_euclid(TICKS_PER_SECOND)
    }

    pub fn since(self, earlier: Ticks) -> Duration {
        Duration::from_nanos((self.0 - earlier.0).max(0) as u64 * 100)
    }

    pub fn seconds_since(self, earlier: Ticks) -> f64 {
        (self.0 - earlier.0) as f64 / TICKS_PER_SECOND as f64
    }

    pub fn plus_seconds(self, seconds: f64) -> Self {
        Ticks(self.0 + (seconds * TICKS_PER_SECOND as f64) as i64)
    }

    pub fn calendar(self) -> Calendar {
        let days = self.0.div_euclid(864_000_000_000);
        let rest = self.0.rem_euclid(864_000_000_000);
        // Civil-from-days (Howard Hinnant), shifted to an era that starts on 0000-03-01.
        let z = days + 306;
        let era = z.div_euclid(146_097);
        let doe = z.rem_euclid(146_097);
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let month = if mp < 10 { mp + 3 } else { mp - 9 };
        let seconds = rest / TICKS_PER_SECOND;
        Calendar {
            year: (yoe + era * 400 + i64::from(month <= 2)) as i32,
            month: month as u32,
            day: (doy - (153 * mp + 2) / 5 + 1) as u32,
            hour: (seconds / 3600) as u32,
            minute: (seconds / 60 % 60) as u32,
            second: (seconds % 60) as u32,
            fraction: (rest % TICKS_PER_SECOND) as u32,
        }
    }

    pub fn from_calendar(c: Calendar) -> Self {
        let y = i64::from(c.year) - i64::from(c.month <= 2);
        let era = y.div_euclid(400);
        let yoe = y.rem_euclid(400);
        let mp = (i64::from(c.month) + 9) % 12;
        let doy = (153 * mp + 2) / 5 + i64::from(c.day) - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        let days = era * 146_097 + doe - 306;
        let seconds = i64::from(c.hour) * 3600 + i64::from(c.minute) * 60 + i64::from(c.second);
        Ticks((days * 86_400 + seconds) * TICKS_PER_SECOND + i64::from(c.fraction))
    }

    /// `2026-12-26T10:18:30.1234567+00:00`, as System.Text.Json writes a UTC `DateTimeOffset`.
    pub fn to_iso(self) -> String {
        let c = self.calendar();
        let mut text =
            format!("{:04}-{:02}-{:02}T{:02}:{:02}:{:02}", c.year, c.month, c.day, c.hour, c.minute, c.second);
        if c.fraction != 0 {
            text.push_str(format!(".{:07}", c.fraction).trim_end_matches('0'));
        }
        text.push_str("+00:00");
        text
    }

    /// Reads ISO 8601 with `Z`, an offset, or nothing (taken as UTC).
    pub fn parse_iso(text: &str) -> Option<Self> {
        let text = text.trim();
        let number = |from: usize, to: usize| text.get(from..to)?.parse::<u32>().ok();
        let bytes = text.as_bytes();
        if bytes.len() < 19 || bytes[4] != b'-' || bytes[7] != b'-' || bytes[13] != b':' || bytes[16] != b':' {
            return None;
        }
        let mut c = Calendar {
            year: number(0, 4)? as i32,
            month: number(5, 7)?,
            day: number(8, 10)?,
            hour: number(11, 13)?,
            minute: number(14, 16)?,
            second: number(17, 19)?,
            fraction: 0,
        };
        if !(1..=12).contains(&c.month) || !(1..=31).contains(&c.day) || c.hour > 23 || c.minute > 59 || c.second > 60 {
            return None;
        }
        let mut rest = &text[19..];
        if let Some(fraction) = rest.strip_prefix('.') {
            let digits = fraction.bytes().take_while(u8::is_ascii_digit).count();
            let kept = &fraction[..digits.min(7)];
            c.fraction = format!("{kept:0<7}").parse().ok()?;
            rest = &fraction[digits..];
        }
        let mut ticks = Self::from_calendar(c).0;
        if let Some(sign) = rest.bytes().next().filter(|b| matches!(b, b'+' | b'-')) {
            let hours: i64 = rest.get(1..3)?.parse().ok()?;
            let minutes: i64 = rest.get(4..6)?.parse().ok()?;
            let offset = (hours * 60 + minutes) * 60 * TICKS_PER_SECOND;
            ticks -= if sign == b'+' { offset } else { -offset };
        }
        Some(Ticks(ticks))
    }
}

impl serde::Serialize for Ticks {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_iso())
    }
}

impl<'de> serde::Deserialize<'de> for Ticks {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = <std::borrow::Cow<'de, str>>::deserialize(deserializer)?;
        Ticks::parse_iso(&text).ok_or_else(|| serde::de::Error::custom("not an ISO 8601 date"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_iso_text() {
        for text in ["2026-12-22T09:23:24.5+00:00", "2000-02-29T00:00:00+00:00", "1999-12-31T23:59:59.1234567+00:00"] {
            assert_eq!(Ticks::parse_iso(text).unwrap().to_iso(), text);
        }
    }

    #[test]
    fn applies_offsets_and_matches_dotnet_ticks() {
        assert_eq!(Ticks::parse_iso("2026-12-22T10:00:00+01:00"), Ticks::parse_iso("2026-12-22T09:00:00Z"));
        assert_eq!(Ticks::parse_iso("1970-01-01T00:00:00Z").unwrap().0, UNIX_EPOCH_TICKS);
        assert_eq!(Ticks::parse_iso("1601-01-01T00:00:00Z").unwrap(), Ticks::from_filetime(0));
        assert!(Ticks::parse_iso("yesterday").is_none());
    }
}
