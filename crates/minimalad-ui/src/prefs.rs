//! Per-user choices of the window. They stay out of the shared configuration, because every user of the PC has their own.

use minimalad_toolkit::Theme;
use minimalad_win32::user_settings::UserSettings;

pub struct Prefs(UserSettings);

impl Prefs {
    pub fn default_location() -> Self {
        Self(UserSettings::current())
    }

    pub fn theme(&self) -> Theme {
        self.0.text("Theme").and_then(|t| Theme::from_name(&t)).unwrap_or_default()
    }

    /// Failing to save a choice of the window is not worth an error message.
    pub fn set_theme(&self, theme: Theme) {
        let _ = self.0.set_text("Theme", theme.name());
    }
}
