//! Per-user choices of the window. They stay out of the shared configuration, because every user of the PC has their own.

use minimalad_capture::Hotkey;
use minimalad_toolkit::Theme;
use minimalad_view_monitor::OverlaySettings;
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

    /// Shortcut of the developer overlay. There is none until the user chooses one.
    pub fn overlay_hotkey(&self) -> Option<Hotkey> {
        self.0.text("PerformanceOverlayHotkey").and_then(|t| Hotkey::parse(&t))
    }

    pub fn set_overlay_hotkey(&self, hotkey: Option<Hotkey>) {
        let _ = self.0.set_text("PerformanceOverlayHotkey", &hotkey.map(Hotkey::to_text).unwrap_or_default());
    }

    /// Where and how the developer overlay is shown.
    pub fn overlay(&self) -> OverlaySettings {
        self.0.text("PerformanceOverlay").and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
    }

    pub fn set_overlay(&self, settings: &OverlaySettings) {
        if let Ok(text) = serde_json::to_string(settings) {
            let _ = self.0.set_text("PerformanceOverlay", &text);
        }
    }
}
