//! Version numbers as .NET and the release tags write them.

use std::cmp::Ordering;

/// Two to four numbers. Missing ones count as zero, so 1.0.2 and 1.0.2.0 are equal.
#[derive(Clone, Copy, Debug)]
pub struct Version {
    parts: [u32; 4],
    written: u8,
}

impl Version {
    pub fn new(major: u32, minor: u32, patch: u32) -> Self {
        Self { parts: [major, minor, patch, 0], written: 3 }
    }

    /// The version of this program.
    pub fn current() -> Self {
        Self::parse(minimalad_core::VERSION).unwrap_or(Self::new(0, 0, 0))
    }

    /// Accepts `1.2`, `1.2.3` and `1.2.3.4`, with an optional leading `v`.
    pub fn parse(text: &str) -> Option<Self> {
        let mut version = Self { parts: [0; 4], written: 0 };
        for part in text.trim_start_matches('v').split('.') {
            let digits = !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
            let slot = version.parts.get_mut(usize::from(version.written))?;
            *slot = digits.then(|| part.parse().ok()).flatten()?;
            version.written += 1;
        }
        (version.written >= 2).then_some(version)
    }
}

impl PartialEq for Version {
    fn eq(&self, other: &Self) -> bool {
        self.parts == other.parts
    }
}

impl Eq for Version {}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> Ordering {
        self.parts.cmp(&other.parts)
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for (i, part) in self.parts[..usize::from(self.written)].iter().enumerate() {
            write!(f, "{}{part}", if i == 0 { "" } else { "." })?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_by_number_and_ignores_missing_parts() {
        let v = |t| Version::parse(t).unwrap();
        assert!(v("1.0.10") > v("1.0.9"));
        assert!(v("2.0.0") > v("1.99.99"));
        assert_eq!(v("1.0.2"), v("v1.0.2.0"));
        assert_eq!(v("v1.0.10").to_string(), "1.0.10");
        assert_eq!(v("1.2").to_string(), "1.2");
        assert_eq!(Version::current().to_string(), minimalad_core::VERSION);
    }

    #[test]
    fn rejects_anything_else() {
        for text in ["", "latest", "1", "1.", "1.2.3.4.5", "1.-2", "1.+2", "1.2-beta", "1.99999999999", " 1.2"] {
            assert!(Version::parse(text).is_none(), "{text}");
        }
    }
}
