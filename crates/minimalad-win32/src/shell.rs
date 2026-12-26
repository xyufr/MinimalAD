//! Small shell tasks: opening files, known folders and environment strings.

use std::path::{Path, PathBuf};

use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::Com::{COINIT, CoInitializeEx, CoUninitialize};
use windows::Win32::System::Environment::ExpandEnvironmentStringsW;
use windows::Win32::UI::Shell::{
    ILCreateFromPathW, ILFree, KF_FLAG_DEFAULT, SHGetKnownFolderPath, SHOpenFolderAndSelectItems, ShellExecuteW,
};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{GUID, PCWSTR, w};

use crate::strings::{from_wide, wide};

pub use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, COINIT_MULTITHREADED};

/// COM on the current thread, for as long as the value lives.
pub struct ComApartment(bool, std::marker::PhantomData<*const ()>);

impl ComApartment {
    pub fn new(kind: COINIT) -> Self {
        // SAFETY: balanced by `CoUninitialize` on drop, on the same thread because the type is not Send.
        Self(unsafe { CoInitializeEx(None, kind) }.is_ok(), std::marker::PhantomData)
    }
}

impl Drop for ComApartment {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: only after a successful initialization.
            unsafe { CoUninitialize() };
        }
    }
}

pub fn expand_environment(text: &str) -> String {
    let source = wide(text);
    let mut buffer = vec![0u16; 1024];
    loop {
        // SAFETY: both strings are null-terminated or carry their length.
        let needed = unsafe { ExpandEnvironmentStringsW(PCWSTR(source.as_ptr()), Some(&mut buffer)) } as usize;
        if needed == 0 {
            return text.to_owned();
        }
        if needed <= buffer.len() {
            return from_wide(&buffer);
        }
        buffer.resize(needed, 0);
    }
}

pub fn known_folder(id: &GUID) -> Option<PathBuf> {
    // SAFETY: the returned string is copied and then freed with CoTaskMemFree, as documented.
    unsafe {
        let path = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok()?;
        let text = path.to_string().ok();
        CoTaskMemFree(Some(path.0.cast()));
        text.map(PathBuf::from)
    }
}

/// Opens a file, folder or link with its default program.
pub fn open(target: &str) -> bool {
    let target = wide(target);
    // SAFETY: all strings are null-terminated.
    let result = unsafe {
        ShellExecuteW(None, w!("open"), PCWSTR(target.as_ptr()), PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL)
    };
    result.0 as isize > 32
}

/// Opens the folder of `path` in Explorer with the file selected. COM must be initialized.
pub fn show_in_explorer(path: &Path) -> bool {
    let wide_path = wide(path);
    // SAFETY: the item list is checked for null and freed once.
    unsafe {
        let item = ILCreateFromPathW(PCWSTR(wide_path.as_ptr()));
        if item.is_null() {
            return false;
        }
        let shown = SHOpenFolderAndSelectItems(item, None, 0).is_ok();
        ILFree(Some(item));
        shown
    }
}
