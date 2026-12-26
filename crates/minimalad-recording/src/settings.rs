//! What is remembered about recordings per user, next to the theme: the mouse effect and the folder.
//! Also names the files.

use std::path::{Path, PathBuf};

use minimalad_win32::registry::{Hive, Key, View};
use minimalad_win32::shell::known_folder;
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::UI::Shell::FOLDERID_Desktop;

use crate::pointer_effects::MouseEffect;

const KEY: &str = r"Software\MinimalAD";
const EFFECT_VALUE: &str = "RecordingMouseEffect";
const FOLDER_VALUE: &str = "RecordingFolder";

pub fn load_mouse_effect() -> MouseEffect {
    load_effect_from(KEY)
}

pub fn save_mouse_effect(effect: MouseEffect) {
    save_effect_to(KEY, effect);
}

fn load_effect_from(key: &str) -> MouseEffect {
    match Key::open(Hive::CurrentUser, key).and_then(|k| k.text(EFFECT_VALUE)).as_deref() {
        Some("Lens") => MouseEffect::Lens,
        Some("None") => MouseEffect::None,
        _ => MouseEffect::Colors,
    }
}

fn save_effect_to(key: &str, effect: MouseEffect) {
    let name = match effect {
        MouseEffect::Colors => "Colors",
        MouseEffect::Lens => "Lens",
        MouseEffect::None => "None",
    };
    if let Ok(key) = Key::create(Hive::CurrentUser, key, View::Default) {
        let _ = key.set_text(EFFECT_VALUE, name);
    }
}

fn desktop() -> PathBuf {
    known_folder(&FOLDERID_Desktop).unwrap_or_else(std::env::temp_dir)
}

/// The folder the user chose for recordings, even if it does not exist at the moment. The desktop unless changed.
pub fn chosen_folder() -> PathBuf {
    folder_from(KEY)
}

/// The folder to use now. The desktop replaces a missing one, for example on a removed USB drive.
pub fn current_folder() -> PathBuf {
    let folder = chosen_folder();
    if folder.is_dir() { folder } else { desktop() }
}

pub fn save_folder(folder: &Path) {
    save_folder_to(KEY, folder);
}

fn folder_from(key: &str) -> PathBuf {
    let chosen = Key::open(Hive::CurrentUser, key).and_then(|k| k.text(FOLDER_VALUE)).filter(|f| !f.is_empty());
    chosen.map_or_else(desktop, PathBuf::from)
}

fn save_folder_to(key: &str, folder: &Path) {
    let Ok(key) = Key::create(Hive::CurrentUser, key, View::Default) else { return };
    let text = folder.to_string_lossy();
    if minimalad_core::text::eq_ignore_case(&text, &desktop().to_string_lossy()) {
        // Not stored, so that it follows when the user moves the desktop.
        let _ = key.delete_value(FOLDER_VALUE);
    } else {
        let _ = key.set_text(FOLDER_VALUE, &text);
    }
}

/// The file for a recording that starts now.
pub fn new_path(folder: &Path) -> PathBuf {
    // SAFETY: plain call.
    let t = unsafe { GetLocalTime() };
    let name =
        format!("MinimalAD_{:04}{:02}{:02}_{:02}{:02}{:02}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond);
    free_path(folder, &name)
}

/// Two recordings can start within one second; the older one must not be overwritten.
fn free_path(folder: &Path, name: &str) -> PathBuf {
    let mut path = folder.join(format!("{name}.mp4"));
    let mut number = 2;
    while path.exists() {
        path = folder.join(format!("{name}_{number}.mp4"));
        number += 1;
    }
    path
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remembers_the_effect_and_the_folder() {
        let key = format!(r"Software\MinimalAD-RecordingTest-{}", std::process::id());
        assert_eq!(MouseEffect::Colors, load_effect_from(&key));
        for effect in [MouseEffect::Lens, MouseEffect::None, MouseEffect::Colors] {
            save_effect_to(&key, effect);
            assert_eq!(effect, load_effect_from(&key));
        }
        assert_eq!(desktop(), folder_from(&key));
        save_folder_to(&key, Path::new(r"Q:\Videos"));
        assert_eq!(Path::new(r"Q:\Videos"), folder_from(&key));
        save_folder_to(&key, &desktop());
        assert!(Key::open(Hive::CurrentUser, &key).unwrap().text(FOLDER_VALUE).is_none());
        minimalad_win32::registry::delete_tree(Hive::CurrentUser, &key).unwrap();
    }

    #[test]
    fn names_do_not_overwrite_a_file() {
        let folder = std::env::temp_dir().join(format!("minimalad-rec-names-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let path = new_path(&folder);
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        assert_eq!("MinimalAD_20260101_120000.mp4".len(), name.len());
        std::fs::write(folder.join("a.mp4"), b"").unwrap();
        assert_eq!(folder.join("a_2.mp4"), free_path(&folder, "a"));
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
