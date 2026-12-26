//! The dialog that asks where to save a picture.

use std::path::PathBuf;

use minimalad_capture::{FolderKind, Settings, output};
use minimalad_core::i18n::t;
use minimalad_toolkit::dialogs::{FileQuery, save_file};
use windows::Win32::Foundation::HWND;

/// Modal, so not from inside of a view.
pub fn ask(owner: HWND, settings: &Settings, filters: &[(&str, &str)], extension: &str) -> Option<PathBuf> {
    let folder = settings.current_folder(FolderKind::Screenshots);
    let query = FileQuery {
        title: t("ShotSaveTitle"),
        filters,
        file_name: &output::default_file_name(extension),
        extension,
        folder: Some(&folder),
    };
    save_file(Some(owner), &query)
}
