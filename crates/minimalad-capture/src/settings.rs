//! Per-user settings of screenshots, in the registry values and formats of the C# version.

use std::path::{Path, PathBuf};

use minimalad_core::text::eq_ignore_case;
use minimalad_win32::registry::{Hive, Key, View};
use minimalad_win32::shell::known_folder;
use windows::Win32::UI::Shell::FOLDERID_Desktop;

use crate::choices::ToolChoices;
use crate::hotkey::Hotkey;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FolderKind {
    Screenshots,
    Recordings,
}

impl FolderKind {
    fn value_name(self) -> &'static str {
        match self {
            FolderKind::Screenshots => "ScreenshotFolder",
            FolderKind::Recordings => "RecordingFolder",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HotkeyKind {
    Screenshot,
    Recording,
}

impl HotkeyKind {
    fn value_name(self) -> &'static str {
        match self {
            HotkeyKind::Screenshot => "ScreenshotHotkey",
            HotkeyKind::Recording => "RecordingHotkey",
        }
    }

    pub fn default_value(self) -> Hotkey {
        match self {
            HotkeyKind::Screenshot => Hotkey::SCREENSHOT_DEFAULT,
            HotkeyKind::Recording => Hotkey::RECORDING_DEFAULT,
        }
    }
}

/// Reading falls back to the default and writing gives up silently, as in the C# version: a locked registry must
/// not get in the way of a screenshot.
#[derive(Clone, Debug)]
pub struct Settings {
    path: String,
}

impl Settings {
    pub const USER_PATH: &str = r"Software\MinimalAD";

    /// The settings of the current user.
    pub fn user() -> Self {
        Self::at(Self::USER_PATH)
    }

    /// Settings in another key below `HKEY_CURRENT_USER`, for tests.
    pub fn at(path: impl Into<String>) -> Self {
        Self { path: path.into() }
    }

    fn read<T>(&self, get: impl FnOnce(&Key) -> Option<T>) -> Option<T> {
        get(&Key::open(Hive::CurrentUser, &self.path)?)
    }

    fn write(&self, set: impl FnOnce(&Key) -> windows::core::Result<()>) {
        if let Ok(key) = Key::create(Hive::CurrentUser, &self.path, View::Default) {
            let _ = set(&key);
        }
    }

    pub fn tool_choices(&self) -> ToolChoices {
        self.read(|k| k.text("ScreenshotTools")).map(|t| ToolChoices::parse(&t)).unwrap_or_default()
    }

    pub fn save_tool_choices(&self, choices: &ToolChoices) {
        self.write(|k| k.set_text("ScreenshotTools", &choices.to_text()));
    }

    /// Whether a screenshot with the shortcut starts with the active window selected. On unless turned off.
    pub fn selects_window(&self) -> bool {
        self.read(|k| k.dword("ScreenshotSelectWindow")) != Some(0)
    }

    pub fn save_selects_window(&self, on: bool) {
        self.write(|k| k.set_dword("ScreenshotSelectWindow", on.into()));
    }

    pub fn hotkey(&self, kind: HotkeyKind) -> Hotkey {
        self.read(|k| k.text(kind.value_name())).and_then(|t| Hotkey::parse(&t)).unwrap_or(kind.default_value())
    }

    pub fn save_hotkey(&self, kind: HotkeyKind, hotkey: Hotkey) {
        self.write(|k| k.set_text(kind.value_name(), &hotkey.to_text()));
    }

    /// Tag of the text recognition language the user chose.
    pub fn ocr_language(&self) -> Option<String> {
        self.read(|k| k.text("OcrLanguage"))
    }

    pub fn save_ocr_language(&self, tag: &str) {
        self.write(|k| k.set_text("OcrLanguage", tag));
    }

    /// The chosen folder, even if it does not exist at the moment. The desktop unless the user chose another one.
    pub fn chosen_folder(&self, kind: FolderKind) -> PathBuf {
        self.read(|k| k.value(kind.value_name())?.expanded())
            .filter(|folder| !folder.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(desktop)
    }

    /// The folder to use now. The desktop replaces a missing one, for example on a removed USB drive.
    pub fn current_folder(&self, kind: FolderKind) -> PathBuf {
        Some(self.chosen_folder(kind)).filter(|f| f.is_dir()).unwrap_or_else(desktop)
    }

    pub fn save_folder(&self, kind: FolderKind, folder: &Path) {
        self.write(|k| {
            if eq_ignore_case(&folder.to_string_lossy(), &desktop().to_string_lossy()) {
                // Not stored, so that it follows when the user moves the desktop.
                k.delete_value(kind.value_name())
            } else {
                k.set_text(kind.value_name(), &folder.to_string_lossy())
            }
        });
    }
}

pub fn desktop() -> PathBuf {
    known_folder(&FOLDERID_Desktop).unwrap_or_default()
}

/// Tries it, because permissions alone do not tell whether files can be created.
pub fn is_writable(folder: &Path) -> bool {
    use std::os::windows::fs::OpenOptionsExt;
    use std::sync::atomic::{AtomicU32, Ordering};
    use windows::Win32::Storage::FileSystem::FILE_FLAG_DELETE_ON_CLOSE;

    static NEXT: AtomicU32 = AtomicU32::new(0);
    let time = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos();
    let name = format!("MinimalAD_{:x}_{:x}_{:x}.tmp", std::process::id(), time, NEXT.fetch_add(1, Ordering::Relaxed));
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .share_mode(0)
        .custom_flags(FILE_FLAG_DELETE_ON_CLOSE.0)
        .open(folder.join(name))
        .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use minimalad_win32::registry::delete_tree;

    struct TestKey(Settings);

    impl TestKey {
        fn new(name: &str) -> Self {
            Self(Settings::at(format!(r"Software\MinimalAD-Test-{}-{name}", std::process::id())))
        }

        fn raw(&self) -> Key {
            Key::create(Hive::CurrentUser, &self.0.path, View::Default).unwrap()
        }
    }

    impl Drop for TestKey {
        fn drop(&mut self) {
            let _ = delete_tree(Hive::CurrentUser, &self.0.path);
        }
    }

    #[test]
    fn missing_key_gives_defaults() {
        let settings = Settings::at(r"Software\MinimalAD-Test-that-does-not-exist");
        assert!(settings.selects_window());
        assert_eq!(settings.tool_choices(), ToolChoices::default());
        assert_eq!(settings.hotkey(HotkeyKind::Screenshot), Hotkey::SCREENSHOT_DEFAULT);
        assert_eq!(settings.hotkey(HotkeyKind::Recording), Hotkey::RECORDING_DEFAULT);
        assert_eq!(settings.chosen_folder(FolderKind::Screenshots), desktop());
        assert_eq!(settings.ocr_language(), None);
    }

    #[test]
    fn values_round_trip_in_the_old_format() {
        let key = TestKey::new("values");
        let settings = &key.0;
        settings.save_selects_window(false);
        assert_eq!(key.raw().dword("ScreenshotSelectWindow"), Some(0));
        assert!(!settings.selects_window());
        settings.save_selects_window(true);
        assert!(settings.selects_window());

        settings.save_hotkey(HotkeyKind::Recording, Hotkey { modifiers: 3, key: 0x52 });
        assert_eq!(key.raw().text("RecordingHotkey").as_deref(), Some("Alt, Control|R"));
        assert_eq!(settings.hotkey(HotkeyKind::Recording).key, 0x52);
        key.raw().set_text("RecordingHotkey", "None|R").unwrap();
        assert_eq!(settings.hotkey(HotkeyKind::Recording), Hotkey::RECORDING_DEFAULT);

        let choices = ToolChoices { shape_kind: Some(1), ..Default::default() };
        settings.save_tool_choices(&choices);
        assert_eq!(settings.tool_choices(), choices);
        settings.save_ocr_language("fr-FR");
        assert_eq!(settings.ocr_language().as_deref(), Some("fr-FR"));
    }

    #[test]
    fn missing_folder_falls_back_and_desktop_is_not_stored() {
        let key = TestKey::new("folder");
        let settings = &key.0;
        let folder = std::env::temp_dir().join(format!("minimalad-capture-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        settings.save_folder(FolderKind::Screenshots, &folder);
        assert_eq!(settings.current_folder(FolderKind::Screenshots), folder);
        assert!(is_writable(&folder));
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 0);
        std::fs::remove_dir(&folder).unwrap();
        assert_eq!(settings.chosen_folder(FolderKind::Screenshots), folder);
        assert_eq!(settings.current_folder(FolderKind::Screenshots), desktop());
        assert!(!is_writable(&folder));
        settings.save_folder(FolderKind::Screenshots, &desktop());
        assert!(key.raw().value("ScreenshotFolder").is_none());
    }
}
