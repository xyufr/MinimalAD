//! Choices of the current user, as texts and numbers under a name.
//!
//! An installed copy keeps them in `HKEY_CURRENT_USER\Software\MinimalAD`, with the names and formats of the C#
//! version. A portable copy and tests keep them in a file, because they must leave the registry alone.

use std::collections::BTreeMap;
use std::path::PathBuf;

use minimalad_core::paths;
use serde::{Deserialize, Serialize};
use windows::core::Result;

use crate::registry::{Hive, Key, View};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UserSettings {
    /// Path of a key below `HKEY_CURRENT_USER`.
    Registry(String),
    File(PathBuf),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
enum Entry {
    Number(u32),
    Text(String),
}

/// Two parts of the program may change the file at the same time.
static FILE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

impl UserSettings {
    pub const PATH: &str = r"Software\MinimalAD";

    /// Where this process keeps them, see [`paths::is_redirected`].
    pub fn current() -> Self {
        if paths::is_redirected() {
            Self::File(paths::user_root().join("settings.json"))
        } else {
            Self::Registry(Self::PATH.into())
        }
    }

    fn read_file(path: &PathBuf) -> BTreeMap<String, Entry> {
        std::fs::read(path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    fn change_file(path: &PathBuf, change: impl FnOnce(&mut BTreeMap<String, Entry>)) -> Result<()> {
        let _lock = FILE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut all = Self::read_file(path);
        change(&mut all);
        let json = serde_json::to_vec_pretty(&all).map_err(std::io::Error::from)?;
        Ok(paths::write_atomic(path, &json)?)
    }

    fn create(path: &str) -> Result<Key> {
        Key::create(Hive::CurrentUser, path, View::Default)
    }

    pub fn text(&self, name: &str) -> Option<String> {
        match self {
            Self::Registry(path) => Key::open(Hive::CurrentUser, path)?.text(name),
            Self::File(path) => match Self::read_file(path).remove(name)? {
                Entry::Text(text) => Some(text),
                Entry::Number(_) => None,
            },
        }
    }

    /// A text in which `%NAME%` stands for a variable of the environment.
    pub fn expanded_text(&self, name: &str) -> Option<String> {
        match self {
            Self::Registry(path) => Key::open(Hive::CurrentUser, path)?.value(name)?.expanded(),
            Self::File(_) => self.text(name).map(|t| crate::shell::expand_environment(&t)),
        }
    }

    pub fn number(&self, name: &str) -> Option<u32> {
        match self {
            Self::Registry(path) => Key::open(Hive::CurrentUser, path)?.dword(name),
            Self::File(path) => match Self::read_file(path).remove(name)? {
                Entry::Number(number) => Some(number),
                Entry::Text(_) => None,
            },
        }
    }

    pub fn flag(&self, name: &str, default: bool) -> bool {
        self.number(name).map_or(default, |v| v != 0)
    }

    pub fn set_text(&self, name: &str, text: &str) -> Result<()> {
        match self {
            Self::Registry(path) => Self::create(path)?.set_text(name, text),
            Self::File(path) => Self::change_file(path, |all| {
                all.insert(name.into(), Entry::Text(text.into()));
            }),
        }
    }

    pub fn set_number(&self, name: &str, number: u32) -> Result<()> {
        match self {
            Self::Registry(path) => Self::create(path)?.set_dword(name, number),
            Self::File(path) => Self::change_file(path, |all| {
                all.insert(name.into(), Entry::Number(number));
            }),
        }
    }

    /// A name that does not exist is no error.
    pub fn remove(&self, name: &str) -> Result<()> {
        match self {
            Self::Registry(path) => match Key::open(Hive::CurrentUser, path) {
                Some(key) if key.value(name).is_some() => Self::create(path)?.delete_value(name),
                _ => Ok(()),
            },
            Self::File(path) => Self::change_file(path, |all| {
                all.remove(name);
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(settings: &UserSettings) {
        assert_eq!(settings.text("Theme"), None);
        assert!(settings.flag("Switch", true));
        settings.remove("Theme").unwrap();
        settings.set_text("Theme", "Sunny").unwrap();
        settings.set_text("Folder", r"%SystemRoot%\Temp").unwrap();
        settings.set_number("Switch", 0).unwrap();
        assert_eq!(settings.text("Theme").as_deref(), Some("Sunny"));
        assert_eq!(settings.number("Theme"), None);
        assert_eq!(settings.text("Switch"), None);
        assert!(!settings.flag("Switch", true));
        settings.remove("Theme").unwrap();
        assert_eq!(settings.text("Theme"), None);
    }

    #[test]
    fn registry_and_file_behave_the_same() {
        let name = format!("MinimalAD-Test-Settings-{}", std::process::id());
        check(&UserSettings::Registry(format!(r"Software\{name}")));
        crate::registry::delete_tree(Hive::CurrentUser, &format!(r"Software\{name}")).unwrap();

        let folder = std::env::temp_dir().join(name);
        let file = UserSettings::File(folder.join("settings.json"));
        check(&file);
        let windows = std::env::var("SystemRoot").unwrap();
        assert_eq!(file.expanded_text("Folder"), Some(format!(r"{windows}\Temp")));
        std::fs::remove_dir_all(folder).unwrap();
    }
}
