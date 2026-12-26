//! Makes sure that only one update runs at a time, also across users.

use minimalad_win32::{OwnedHandle, wide};
use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError};
use windows::Win32::System::Threading::CreateMutexW;
use windows::core::PCWSTR;

use crate::{Result, UpdateError};

/// Held during the download and the hand-over. Windows releases it when the process ends, however it ends.
#[derive(Debug)]
pub struct UpdateLock(#[allow(dead_code, reason = "kept for its drop")] OwnedHandle);

impl UpdateLock {
    pub const NAME: &'static str = r"Global\MinimalAD.Update";

    pub fn acquire(name: &str) -> Result<Self> {
        let name = wide(name);
        // The existence of the object is the lock, not its ownership: that would belong to one thread.
        // SAFETY: `name` is null-terminated and the handle is owned below. Nothing runs before GetLastError.
        let (handle, existed) = unsafe {
            let handle = CreateMutexW(None, false, PCWSTR(name.as_ptr()));
            (handle, GetLastError() == ERROR_ALREADY_EXISTS)
        };
        // Access denied means that another user has it.
        // SAFETY: the handle was just created for this value alone.
        let handle = handle.ok().and_then(|h| unsafe { OwnedHandle::new(h) }).ok_or(UpdateError::Busy)?;
        if existed { Err(UpdateError::Busy) } else { Ok(Self(handle)) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allows_one_at_a_time() {
        let name = format!(r"Local\MinimalAD.Update.Test.{}", std::process::id());
        let first = UpdateLock::acquire(&name).unwrap();
        assert!(matches!(UpdateLock::acquire(&name), Err(UpdateError::Busy)));
        drop(first);
        assert!(UpdateLock::acquire(&name).is_ok());
    }
}
