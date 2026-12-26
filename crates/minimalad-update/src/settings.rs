//! The "check for updates automatically" setting. On unless turned off.

use std::path::PathBuf;

use minimalad_win32::registry::{Hive, Key, View};

const VALUE_NAME: &str = "AutoUpdateCheck";

/// Where the setting is kept.
pub enum AutoCheck {
    /// Per user next to the theme, shared with the C# version.
    Registry(String),
    /// In the redirected data folder, for portable mode and tests.
    File(PathBuf),
}

impl AutoCheck {
    pub fn default_location() -> Self {
        if minimalad_core::paths::is_redirected() {
            Self::File(minimalad_core::paths::user_root().join("auto-update-check.txt"))
        } else {
            Self::Registry(r"Software\MinimalAD".into())
        }
    }

    pub fn load(&self) -> bool {
        match self {
            Self::Registry(path) => Key::open(Hive::CurrentUser, path).and_then(|k| k.dword(VALUE_NAME)) != Some(0),
            Self::File(path) => std::fs::read_to_string(path).map_or(true, |t| t.trim() != "0"),
        }
    }

    pub fn save(&self, enabled: bool) -> std::io::Result<()> {
        match self {
            Self::Registry(path) => Key::create(Hive::CurrentUser, path, View::Default)
                .and_then(|k| k.set_dword(VALUE_NAME, enabled.into()))
                .map_err(Into::into),
            Self::File(path) => minimalad_core::paths::write_atomic(path, if enabled { b"1" } else { b"0" }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use minimalad_win32::registry::delete_tree;

    fn check(setting: &AutoCheck) {
        assert!(setting.load(), "on by default");
        setting.save(false).unwrap();
        assert!(!setting.load());
        setting.save(true).unwrap();
        assert!(setting.load());
    }

    #[test]
    fn is_on_until_turned_off() {
        let path = format!(r"Software\MinimalAD-Test-Update-{}", std::process::id());
        check(&AutoCheck::Registry(path.clone()));
        delete_tree(Hive::CurrentUser, &path).unwrap();

        let dir = crate::test_support::TestDir::new();
        check(&AutoCheck::File(dir.path().join("user").join("auto.txt")));
    }
}
