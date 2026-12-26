//! Starting the monitor with Windows, under the same value name as the C# version.

use std::path::Path;

use minimalad_win32::registry::{Hive, Key, View};
use minimalad_win32::windows::core::Result;

const VALUE: &str = "MinimalADMonitor";

/// The Run key of the signed-in user. Tests use a key of their own.
pub struct Autostart<'a> {
    key: &'a str,
}

impl Default for Autostart<'_> {
    fn default() -> Self {
        Self::at(r"SOFTWARE\Microsoft\Windows\CurrentVersion\Run")
    }
}

impl<'a> Autostart<'a> {
    /// Uses another key below HKEY_CURRENT_USER.
    pub fn at(key: &'a str) -> Self {
        Self { key }
    }

    pub fn is_enabled(&self) -> bool {
        Key::open(Hive::CurrentUser, self.key)
            .and_then(|key| key.text(VALUE))
            .is_some_and(|command| !command.trim().is_empty())
    }

    pub fn enable(&self, program: &Path) -> Result<()> {
        let command = format!("\"{}\" --minimized --no-auto-install", program.display());
        Key::create(Hive::CurrentUser, self.key, View::Default)?.set_text(VALUE, &command)
    }

    pub fn disable(&self) -> Result<()> {
        if Key::open(Hive::CurrentUser, self.key).is_none() {
            return Ok(());
        }
        Key::create(Hive::CurrentUser, self.key, View::Default)?.delete_value(VALUE)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use minimalad_win32::registry::delete_tree;

    #[test]
    fn writes_the_command_of_the_csharp_version() {
        let path = format!(r"Software\MinimalAD-Test-Autostart-{}", std::process::id());
        let autostart = Autostart::at(&path);
        autostart.disable().unwrap();
        assert!(!autostart.is_enabled());
        autostart.enable(Path::new(r"C:\Program Files\MinimalAD\MinimalAD.exe")).unwrap();
        assert!(autostart.is_enabled());
        let command = Key::open(Hive::CurrentUser, &path).unwrap().text(VALUE);
        let expected = r#""C:\Program Files\MinimalAD\MinimalAD.exe" --minimized --no-auto-install"#;
        assert_eq!(command.as_deref(), Some(expected));
        autostart.disable().unwrap();
        assert!(!autostart.is_enabled());
        delete_tree(Hive::CurrentUser, &path).unwrap();
    }
}
