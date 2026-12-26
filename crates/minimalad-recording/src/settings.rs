//! What is remembered about recordings per user, next to the theme: the mouse effect, frame rate, sound and folder.
//! Also names the files.

use std::path::{Path, PathBuf};

use minimalad_win32::shell::known_folder;
use minimalad_win32::user_settings::UserSettings;
use windows::Win32::Storage::FileSystem::{DELETE, FILE_FLAG_DELETE_ON_CLOSE};
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::UI::Shell::FOLDERID_Desktop;

use crate::pointer_effects::MouseEffect;
use crate::video_format::FrameRate;

const EFFECT_VALUE: &str = "RecordingMouseEffect";
const FOLDER_VALUE: &str = "RecordingFolder";
const FRAME_RATE_VALUE: &str = "RecordingFrameRate";
const SOUND_VALUE: &str = "RecordingSound";

pub fn load_mouse_effect() -> MouseEffect {
    effect_from(&UserSettings::current())
}

/// Failing to save one of these choices is not worth an error message.
pub fn save_mouse_effect(effect: MouseEffect) {
    save_effect_to(&UserSettings::current(), effect);
}

fn effect_from(settings: &UserSettings) -> MouseEffect {
    match settings.text(EFFECT_VALUE).as_deref() {
        Some("Lens") => MouseEffect::Lens,
        Some("None") => MouseEffect::None,
        _ => MouseEffect::Colors,
    }
}

fn save_effect_to(settings: &UserSettings, effect: MouseEffect) {
    let name = match effect {
        MouseEffect::Colors => "Colors",
        MouseEffect::Lens => "Lens",
        MouseEffect::None => "None",
    };
    let _ = settings.set_text(EFFECT_VALUE, name);
}

pub fn load_frame_rate() -> FrameRate {
    frame_rate_from(&UserSettings::current())
}

pub fn save_frame_rate(rate: FrameRate) {
    let _ = UserSettings::current().set_number(FRAME_RATE_VALUE, rate.per_second());
}

fn frame_rate_from(settings: &UserSettings) -> FrameRate {
    if settings.number(FRAME_RATE_VALUE) == Some(60) { FrameRate::Fps60 } else { FrameRate::Fps30 }
}

/// Whether recordings start with the sound of the PC.
pub fn load_sound() -> bool {
    UserSettings::current().flag(SOUND_VALUE, true)
}

pub fn save_sound(on: bool) {
    let _ = UserSettings::current().set_number(SOUND_VALUE, on.into());
}

/// The folder unless the user chooses another one.
pub fn desktop() -> PathBuf {
    known_folder(&FOLDERID_Desktop).unwrap_or_else(std::env::temp_dir)
}

/// The folder the user chose for recordings, even if it does not exist at the moment. The desktop unless changed.
pub fn chosen_folder() -> PathBuf {
    folder_from(&UserSettings::current())
}

/// The folder to use now. The desktop replaces a missing one, for example on a removed USB drive.
pub fn current_folder() -> PathBuf {
    let folder = chosen_folder();
    if folder.is_dir() { folder } else { desktop() }
}

pub fn save_folder(folder: &Path) {
    save_folder_to(&UserSettings::current(), folder);
}

fn folder_from(settings: &UserSettings) -> PathBuf {
    settings.text(FOLDER_VALUE).filter(|f| !f.is_empty()).map_or_else(desktop, PathBuf::from)
}

fn save_folder_to(settings: &UserSettings, folder: &Path) {
    let text = folder.to_string_lossy();
    let _ = if minimalad_core::text::eq_ignore_case(&text, &desktop().to_string_lossy()) {
        // Not stored, so that it follows when the user moves the desktop.
        settings.remove(FOLDER_VALUE)
    } else {
        settings.set_text(FOLDER_VALUE, &text)
    };
}

/// Tries it, because permissions alone do not tell whether files can be created.
pub fn is_writable(folder: &Path) -> bool {
    use std::os::windows::fs::OpenOptionsExt;
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let number = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let name = format!("MinimalAD_{}_{number}.tmp", std::process::id());
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .access_mode(DELETE.0)
        .share_mode(0)
        .custom_flags(FILE_FLAG_DELETE_ON_CLOSE.0)
        .open(folder.join(name))
        .is_ok()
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
    fn remembers_the_choices() {
        let temp = std::env::temp_dir().join(format!("minimalad-rec-settings-{}", std::process::id()));
        let settings = UserSettings::File(temp.join("settings.json"));
        assert_eq!(MouseEffect::Colors, effect_from(&settings));
        for effect in [MouseEffect::Lens, MouseEffect::None, MouseEffect::Colors] {
            save_effect_to(&settings, effect);
            assert_eq!(effect, effect_from(&settings));
        }
        assert_eq!(FrameRate::Fps30, frame_rate_from(&settings));
        settings.set_number(FRAME_RATE_VALUE, FrameRate::Fps60.per_second()).unwrap();
        assert_eq!(FrameRate::Fps60, frame_rate_from(&settings));
        assert_eq!(desktop(), folder_from(&settings));
        save_folder_to(&settings, Path::new(r"Q:\Videos"));
        assert_eq!(Path::new(r"Q:\Videos"), folder_from(&settings));
        save_folder_to(&settings, &desktop());
        assert!(settings.text(FOLDER_VALUE).is_none());
        std::fs::remove_dir_all(&temp).unwrap();
    }

    #[test]
    fn finds_out_whether_a_folder_is_writable() {
        let folder = std::env::temp_dir().join(format!("minimalad-rec-writable-{}", std::process::id()));
        assert!(!is_writable(&folder), "it does not exist yet");
        std::fs::create_dir_all(&folder).unwrap();
        assert!(is_writable(&folder));
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 0, "nothing is left behind");
        std::fs::remove_dir_all(&folder).unwrap();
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
