//! File pickers, the color picker and the clipboard.

use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};

use minimalad_renderer::Color;
use minimalad_win32::{from_wide, wide};
use windows::Win32::Foundation::{COLORREF, GlobalFree, HANDLE, HGLOBAL, HWND};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree};
use windows::Win32::System::DataExchange::*;
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock};
use windows::Win32::System::Ole::CF_UNICODETEXT;
use windows::Win32::UI::Controls::Dialogs::{CC_ANYCOLOR, CC_FULLOPEN, CC_RGBINIT, CHOOSECOLORW, ChooseColorW};
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::*;
use windows::core::{Interface, PCWSTR, Result};

/// What a file picker offers.
#[derive(Clone, Debug, Default)]
pub struct FileQuery<'a> {
    pub title: &'a str,
    /// Description and patterns, such as `("PNG", "*.png")`.
    pub filters: &'a [(&'a str, &'a str)],
    pub file_name: &'a str,
    /// Added when the user types a name without one. Without the dot.
    pub extension: &'a str,
    pub folder: Option<&'a Path>,
}

fn show(dialog: &IFileDialog, owner: Option<HWND>, query: &FileQuery<'_>, extra: FILEOPENDIALOGOPTIONS) -> Result<()> {
    let title = wide(query.title);
    let name = wide(query.file_name);
    let extension = wide(query.extension);
    let texts: Vec<(Vec<u16>, Vec<u16>)> = query.filters.iter().map(|(a, b)| (wide(*a), wide(*b))).collect();
    let filters: Vec<COMDLG_FILTERSPEC> = texts
        .iter()
        .map(|(a, b)| COMDLG_FILTERSPEC { pszName: PCWSTR(a.as_ptr()), pszSpec: PCWSTR(b.as_ptr()) })
        .collect();
    // SAFETY: all strings are null-terminated and outlive the calls.
    unsafe {
        dialog.SetOptions(dialog.GetOptions()? | extra | FOS_FORCEFILESYSTEM)?;
        if !query.title.is_empty() {
            dialog.SetTitle(PCWSTR(title.as_ptr()))?;
        }
        if !filters.is_empty() {
            dialog.SetFileTypes(&filters)?;
        }
        if !query.file_name.is_empty() {
            dialog.SetFileName(PCWSTR(name.as_ptr()))?;
        }
        if !query.extension.is_empty() {
            dialog.SetDefaultExtension(PCWSTR(extension.as_ptr()))?;
        }
        if let Some(folder) = query.folder {
            let folder = wide(folder);
            if let Ok(item) = SHCreateItemFromParsingName::<_, _, IShellItem>(PCWSTR(folder.as_ptr()), None) {
                dialog.SetFolder(&item)?;
            }
        }
        dialog.Show(owner)
    }
}

fn path_of(item: &IShellItem) -> Option<PathBuf> {
    // SAFETY: the returned string is null-terminated and freed after it is copied.
    unsafe {
        let name = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path = std::ffi::OsString::from_wide(name.as_wide());
        CoTaskMemFree(Some(name.0.cast()));
        Some(path.into())
    }
}

/// Modal. Call it through [`crate::defer`], not from inside `View::ui`. Needs COM on this thread.
pub fn open_file(owner: Option<HWND>, query: &FileQuery<'_>) -> Option<PathBuf> {
    open_files(owner, query, FILEOPENDIALOGOPTIONS(0)).into_iter().next()
}

pub fn open_many_files(owner: Option<HWND>, query: &FileQuery<'_>) -> Vec<PathBuf> {
    open_files(owner, query, FOS_ALLOWMULTISELECT)
}

pub fn pick_folder(owner: Option<HWND>, query: &FileQuery<'_>) -> Option<PathBuf> {
    open_files(owner, query, FOS_PICKFOLDERS).into_iter().next()
}

fn open_files(owner: Option<HWND>, query: &FileQuery<'_>, options: FILEOPENDIALOGOPTIONS) -> Vec<PathBuf> {
    let run = || -> Result<Vec<PathBuf>> {
        // SAFETY: plain COM calls on objects created here.
        unsafe {
            let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
            show(&dialog.cast()?, owner, query, options | FOS_FILEMUSTEXIST)?;
            let items = dialog.GetResults()?;
            (0..items.GetCount()?)
                .map(|i| items.GetItemAt(i))
                .filter_map(|i| i.map(|i| path_of(&i)).transpose())
                .collect()
        }
    };
    run().unwrap_or_default()
}

pub fn save_file(owner: Option<HWND>, query: &FileQuery<'_>) -> Option<PathBuf> {
    // SAFETY: plain COM calls on objects created here.
    unsafe {
        let dialog: IFileSaveDialog = CoCreateInstance(&FileSaveDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        show(&dialog.cast().ok()?, owner, query, FOS_OVERWRITEPROMPT).ok()?;
        path_of(&dialog.GetResult().ok()?)
    }
}

pub fn pick_color(owner: Option<HWND>, current: Color) -> Option<Color> {
    let [r, g, b, _] = current.channels();
    let mut custom = [COLORREF(0x00FF_FFFF); 16];
    let mut choice = CHOOSECOLORW {
        lStructSize: size_of::<CHOOSECOLORW>() as u32,
        hwndOwner: owner.unwrap_or_default(),
        rgbResult: COLORREF(u32::from_le_bytes([r, g, b, 0])),
        lpCustColors: custom.as_mut_ptr(),
        Flags: CC_RGBINIT | CC_FULLOPEN | CC_ANYCOLOR,
        ..Default::default()
    };
    // SAFETY: the structure and the custom colors outlive the modal call.
    if !unsafe { ChooseColorW(&mut choice) }.as_bool() {
        return None;
    }
    let [r, g, b, _] = choice.rgbResult.0.to_le_bytes();
    Some(Color::rgb(u32::from_be_bytes([0, r, g, b])))
}

struct Clipboard;

impl Clipboard {
    /// Another program may hold the clipboard for a moment.
    fn open() -> Option<Self> {
        for _ in 0..10 {
            // SAFETY: closed on drop.
            if unsafe { OpenClipboard(None) }.is_ok() {
                return Some(Self);
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        None
    }
}

impl Drop for Clipboard {
    fn drop(&mut self) {
        // SAFETY: opened by this thread.
        let _ = unsafe { CloseClipboard() };
    }
}

pub fn clipboard_text() -> Option<String> {
    let _open = Clipboard::open()?;
    // SAFETY: the memory belongs to the clipboard and stays valid while it is open; reads stay below its size.
    unsafe {
        let memory = HGLOBAL(GetClipboardData(CF_UNICODETEXT.0.into()).ok()?.0);
        let data: *const u16 = GlobalLock(memory).cast();
        if data.is_null() {
            return None;
        }
        let text = from_wide(std::slice::from_raw_parts(data, GlobalSize(memory) / 2));
        let _ = GlobalUnlock(memory);
        Some(text)
    }
}

pub fn set_clipboard_text(text: &str) -> bool {
    let data = wide(text);
    let bytes = data.iter().flat_map(|u| u.to_le_bytes()).collect::<Vec<u8>>();
    set_clipboard(&[(CF_UNICODETEXT.0.into(), &bytes)])
}

/// Replaces the clipboard with the same content in several formats.
pub fn set_clipboard(formats: &[(u32, &[u8])]) -> bool {
    let Some(_open) = Clipboard::open() else {
        return false;
    };
    // SAFETY: each block is written within its size; the clipboard owns it after SetClipboardData succeeds.
    unsafe {
        if EmptyClipboard().is_err() {
            return false;
        }
        let mut all = true;
        for (format, bytes) in formats {
            let Ok(memory) = GlobalAlloc(GMEM_MOVEABLE, bytes.len().max(1)) else {
                return false;
            };
            let target: *mut u8 = GlobalLock(memory).cast();
            if target.is_null() {
                let _ = GlobalFree(Some(memory));
                return false;
            }
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), target, bytes.len());
            let _ = GlobalUnlock(memory);
            if SetClipboardData(*format, Some(HANDLE(memory.0))).is_err() {
                let _ = GlobalFree(Some(memory));
                all = false;
            }
        }
        all
    }
}
