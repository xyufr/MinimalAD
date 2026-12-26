//! Owned kernel handles.

use windows::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};

/// Closes its handle on drop.
#[derive(Debug)]
pub struct OwnedHandle(HANDLE);

// SAFETY: kernel handles are process-wide and may be used and closed from any thread.
unsafe impl Send for OwnedHandle {}
// SAFETY: as above; the wrapper has no interior state.
unsafe impl Sync for OwnedHandle {}

impl OwnedHandle {
    /// Takes ownership. Returns `None` for null and `INVALID_HANDLE_VALUE`.
    ///
    /// # Safety
    /// The handle must be closable with `CloseHandle` and not be owned by anything else.
    pub unsafe fn new(handle: HANDLE) -> Option<Self> {
        (!handle.0.is_null() && handle != INVALID_HANDLE_VALUE).then_some(Self(handle))
    }

    pub fn raw(&self) -> HANDLE {
        self.0
    }
}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        // SAFETY: the handle is owned by this value and closed exactly once.
        let _ = unsafe { CloseHandle(self.0) };
    }
}
