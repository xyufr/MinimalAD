//! Reads what a .lnk file points to without looking for or opening the target, and shows files in Explorer.

use minimalad_win32::shell::{COINIT_APARTMENTTHREADED, ComApartment, show_in_explorer};
use minimalad_win32::{from_wide, wide};
use windows::Win32::Foundation::{FreeLibrary, HMODULE};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, IPersistFile, STGM_READ};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};
use windows::Win32::UI::Shell::{IShellLinkW, SLGP_RAWPATH, ShellLink};
use windows::core::{Interface, PCWSTR, Result, s, w};

use crate::files::file_exists;

/// The target and its arguments. The target is empty for shortcuts to things that are not files, such as store apps.
/// Needs COM in a single-threaded apartment; on other threads, Windows Installer does not resolve its shortcuts.
pub(crate) fn read(path: &str, installer: &mut Option<Installer>) -> Result<(String, String)> {
    let wide_path = wide(path);
    let (mut target, mut arguments) = ([0u16; 1024], [0u16; 4096]);
    // SAFETY: COM is initialized by the caller, and all buffers carry their length.
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        link.cast::<IPersistFile>()?.Load(PCWSTR(wide_path.as_ptr()), STGM_READ)?;
        link.GetPath(&mut target, std::ptr::null_mut(), SLGP_RAWPATH.0 as u32)?;
        link.GetArguments(&mut arguments)?;
    }
    // Loaded for the first shortcut only.
    let installed = installer.get_or_insert_with(Installer::load).find_target(&wide_path);
    Ok((installed.unwrap_or_else(|| from_wide(&target)), from_wide(&arguments)))
}

type GetShortcutTarget = unsafe extern "system" fn(*const u16, *mut u16, *mut u16, *mut u16) -> u32;
type GetComponentPath = unsafe extern "system" fn(*const u16, *const u16, *mut u16, *mut u32) -> i32;

/// Windows Installer. Loaded only while the list is read, because it is large.
pub(crate) struct Installer(Option<(HMODULE, GetShortcutTarget, GetComponentPath)>);

impl Installer {
    fn load() -> Self {
        // SAFETY: a library of Windows from its own folder. The types match the documented functions, and the pointers
        // are only used while the library is loaded.
        Self(unsafe {
            LoadLibraryExW(w!("msi.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32).ok().and_then(|library| {
                let shortcut = GetProcAddress(library, s!("MsiGetShortcutTargetW"));
                let component = GetProcAddress(library, s!("MsiGetComponentPathW"));
                if let (Some(shortcut), Some(component)) = (shortcut, component) {
                    return Some((
                        library,
                        std::mem::transmute::<unsafe extern "system" fn() -> isize, GetShortcutTarget>(shortcut),
                        std::mem::transmute::<unsafe extern "system" fn() -> isize, GetComponentPath>(component),
                    ));
                }
                let _ = FreeLibrary(library);
                None
            })
        })
    }

    /// Shortcuts made by Windows Installer name a product instead of a file; their path is only the icon. `None` for
    /// other shortcuts.
    fn find_target(&self, shortcut: &[u16]) -> Option<String> {
        const INSTALLED_LOCALLY: i32 = 3;
        let (_, get_target, get_path) = self.0.as_ref()?;
        let [mut product, mut feature, mut component] = [[0u16; 39]; 3];
        let mut path = [0u16; 1024];
        let mut length = path.len() as u32;
        // SAFETY: the shortcut is null-terminated, product codes have 38 characters, and `length` is that of `path`.
        unsafe {
            if get_target(shortcut.as_ptr(), product.as_mut_ptr(), feature.as_mut_ptr(), component.as_mut_ptr()) != 0 {
                return None;
            }
            let state = get_path(product.as_ptr(), component.as_ptr(), path.as_mut_ptr(), &mut length);
            // Not installed on this computer: better no file than the icon.
            Some(if state == INSTALLED_LOCALLY { from_wide(&path) } else { String::new() })
        }
    }
}

impl Drop for Installer {
    fn drop(&mut self) {
        if let Some((library, ..)) = self.0.take() {
            // SAFETY: loaded once in `load`; the function pointers are gone with this value.
            let _ = unsafe { FreeLibrary(library) };
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpenLocation {
    Opened,
    /// The file no longer exists.
    Gone,
    Failed,
}

/// Shows a file in Explorer. Blocks until Explorer has answered.
pub fn open_location(path: &str) -> OpenLocation {
    if !file_exists(path) {
        return OpenLocation::Gone;
    }
    let _com = ComApartment::new(COINIT_APARTMENTTHREADED);
    if show_in_explorer(path.as_ref()) { OpenLocation::Opened } else { OpenLocation::Failed }
}
