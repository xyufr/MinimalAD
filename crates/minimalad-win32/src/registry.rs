//! Registry access. Missing keys and values are `None`, not errors.

use windows::Win32::Foundation::{ERROR_MORE_DATA, ERROR_SUCCESS, WIN32_ERROR};
use windows::Win32::System::Registry::*;
use windows::core::{Error, PCWSTR, PWSTR, Result};

use crate::strings::{from_wide, wide};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hive {
    CurrentUser,
    LocalMachine,
    Users,
    ClassesRoot,
}

impl Hive {
    fn raw(self) -> HKEY {
        match self {
            Hive::CurrentUser => HKEY_CURRENT_USER,
            Hive::LocalMachine => HKEY_LOCAL_MACHINE,
            Hive::Users => HKEY_USERS,
            Hive::ClassesRoot => HKEY_CLASSES_ROOT,
        }
    }
}

/// Which registry view a 32/64-bit split key is read from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum View {
    #[default]
    Default,
    Bits64,
    Bits32,
}

impl View {
    fn flags(self) -> REG_SAM_FLAGS {
        match self {
            View::Default => REG_SAM_FLAGS(0),
            View::Bits64 => KEY_WOW64_64KEY,
            View::Bits32 => KEY_WOW64_32KEY,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Value {
    pub kind: REG_VALUE_TYPE,
    pub data: Vec<u8>,
}

impl Value {
    pub fn text(&self) -> Option<String> {
        matches!(self.kind, REG_SZ | REG_EXPAND_SZ).then(|| from_wide(&self.units()))
    }

    /// Text with `%VARIABLES%` filled in when the value has the expandable type.
    pub fn expanded(&self) -> Option<String> {
        let text = self.text()?;
        Some(if self.kind == REG_EXPAND_SZ { crate::shell::expand_environment(&text) } else { text })
    }

    pub fn texts(&self) -> Option<Vec<String>> {
        (self.kind == REG_MULTI_SZ)
            .then(|| self.units().split(|c| *c == 0).filter(|s| !s.is_empty()).map(String::from_utf16_lossy).collect())
    }

    pub fn dword(&self) -> Option<u32> {
        (self.kind == REG_DWORD).then(|| Some(u32::from_le_bytes(self.data.get(..4)?.try_into().ok()?))).flatten()
    }

    fn units(&self) -> Vec<u16> {
        self.data.as_chunks::<2>().0.iter().map(|b| u16::from_le_bytes(*b)).collect()
    }
}

/// An open key, closed on drop.
#[derive(Debug)]
pub struct Key(HKEY);

// SAFETY: registry handles may be used from any thread.
unsafe impl Send for Key {}

fn check(code: WIN32_ERROR) -> Result<()> {
    if code == ERROR_SUCCESS { Ok(()) } else { Err(Error::from_hresult(code.to_hresult())) }
}

impl Key {
    pub fn open(hive: Hive, path: &str) -> Option<Self> {
        Self::open_with(hive, path, KEY_READ, View::Default).ok()
    }

    pub fn open_view(hive: Hive, path: &str, view: View) -> Option<Self> {
        Self::open_with(hive, path, KEY_READ, view).ok()
    }

    pub fn open_with(hive: Hive, path: &str, access: REG_SAM_FLAGS, view: View) -> Result<Self> {
        let (path, mut key) = (wide(path), HKEY::default());
        // SAFETY: `path` is null-terminated and `key` receives the handle.
        check(unsafe { RegOpenKeyExW(hive.raw(), PCWSTR(path.as_ptr()), None, access | view.flags(), &mut key) })?;
        Ok(Self(key))
    }

    /// Opens for reading and writing, creating the key when it is missing.
    pub fn create(hive: Hive, path: &str, view: View) -> Result<Self> {
        let (path, mut key) = (wide(path), HKEY::default());
        // SAFETY: as in `open_with`; the unused outputs are optional.
        check(unsafe {
            RegCreateKeyExW(
                hive.raw(),
                PCWSTR(path.as_ptr()),
                None,
                PCWSTR::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_READ | KEY_WRITE | view.flags(),
                None,
                &mut key,
                None,
            )
        })?;
        Ok(Self(key))
    }

    pub fn raw(&self) -> HKEY {
        self.0
    }

    /// Writes the hive of this key to the disk now. Otherwise Windows does it later, and a PC that is switched off
    /// before loses the changes.
    pub fn flush(&self) -> Result<()> {
        // SAFETY: an open key.
        check(unsafe { RegFlushKey(self.0) })
    }

    pub fn value(&self, name: &str) -> Option<Value> {
        let name = wide(name);
        let mut data = vec![0u8; 256];
        loop {
            let (mut kind, mut size) = (REG_VALUE_TYPE(0), data.len() as u32);
            // SAFETY: `size` is the length of `data`, and the call never writes more than that.
            let code = unsafe {
                RegQueryValueExW(
                    self.0,
                    PCWSTR(name.as_ptr()),
                    None,
                    Some(&mut kind),
                    Some(data.as_mut_ptr()),
                    Some(&mut size),
                )
            };
            if code == ERROR_MORE_DATA {
                // The value may grow between two calls, so leave some room.
                data.resize(size as usize + 256, 0);
                continue;
            }
            check(code).ok()?;
            data.truncate(size as usize);
            return Some(Value { kind, data });
        }
    }

    pub fn text(&self, name: &str) -> Option<String> {
        self.value(name)?.text()
    }

    pub fn dword(&self, name: &str) -> Option<u32> {
        self.value(name)?.dword()
    }

    pub fn set(&self, name: &str, value: &Value) -> Result<()> {
        let name = wide(name);
        // SAFETY: the slice carries its own length.
        check(unsafe { RegSetValueExW(self.0, PCWSTR(name.as_ptr()), None, value.kind, Some(&value.data)) })
    }

    pub fn set_text(&self, name: &str, text: &str) -> Result<()> {
        let data = wide(text).iter().flat_map(|c| c.to_le_bytes()).collect();
        self.set(name, &Value { kind: REG_SZ, data })
    }

    pub fn set_dword(&self, name: &str, value: u32) -> Result<()> {
        self.set(name, &Value { kind: REG_DWORD, data: value.to_le_bytes().to_vec() })
    }

    /// Deletes a value. A value that does not exist counts as deleted.
    pub fn delete_value(&self, name: &str) -> Result<()> {
        if self.value(name).is_none() {
            return Ok(());
        }
        let name = wide(name);
        // SAFETY: `name` is null-terminated.
        check(unsafe { RegDeleteValueW(self.0, PCWSTR(name.as_ptr())) })
    }

    pub fn value_names(&self) -> Vec<String> {
        let mut names = Vec::new();
        let mut buffer = vec![0u16; 16_384];
        for index in 0.. {
            let mut length = buffer.len() as u32;
            // SAFETY: the buffer holds the longest name the registry allows, and `length` is its size.
            let code = unsafe {
                RegEnumValueW(self.0, index, Some(PWSTR(buffer.as_mut_ptr())), &mut length, None, None, None, None)
            };
            if code != ERROR_SUCCESS {
                break;
            }
            names.push(String::from_utf16_lossy(&buffer[..length as usize]));
        }
        names
    }

    pub fn subkeys(&self) -> Vec<String> {
        let mut names = Vec::new();
        let mut buffer = [0u16; 256];
        for index in 0.. {
            let mut length = buffer.len() as u32;
            // SAFETY: key names have at most 255 characters.
            let code = unsafe {
                RegEnumKeyExW(self.0, index, Some(PWSTR(buffer.as_mut_ptr())), &mut length, None, None, None, None)
            };
            if code != ERROR_SUCCESS {
                break;
            }
            names.push(String::from_utf16_lossy(&buffer[..length as usize]));
        }
        names
    }
}

impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: the key is owned and closed exactly once.
        let _ = unsafe { RegCloseKey(self.0) };
    }
}

/// Deletes a key with everything below it. A key that does not exist counts as deleted.
pub fn delete_tree(hive: Hive, path: &str) -> Result<()> {
    if Key::open(hive, path).is_none() {
        return Ok(());
    }
    let path = wide(path);
    // SAFETY: `path` is null-terminated.
    check(unsafe { RegDeleteTreeW(hive.raw(), PCWSTR(path.as_ptr())) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_values() {
        let path = format!(r"Software\MinimalAD-Test-{}", std::process::id());
        let key = Key::create(Hive::CurrentUser, &path, View::Default).unwrap();
        let long = "é".repeat(400);
        key.set_text("text", &long).unwrap();
        key.set_dword("number", 42).unwrap();
        assert_eq!(key.text("text").as_deref(), Some(long.as_str()));
        assert_eq!(key.dword("number"), Some(42));
        assert_eq!(key.dword("text"), None);
        let mut names = key.value_names();
        names.sort();
        assert_eq!(names, ["number", "text"]);
        key.delete_value("text").unwrap();
        key.delete_value("text").unwrap();
        assert!(key.value("text").is_none());
        drop(key);
        delete_tree(Hive::CurrentUser, &path).unwrap();
        assert!(Key::open(Hive::CurrentUser, &path).is_none());
    }
}
