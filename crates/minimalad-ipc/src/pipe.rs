//! Overlapped reading and writing with time limits.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use minimalad_win32::OwnedHandle;
use windows::Win32::Foundation::{
    ERROR_BROKEN_PIPE, ERROR_IO_PENDING, ERROR_NO_DATA, ERROR_PIPE_CONNECTED, ERROR_PIPE_NOT_CONNECTED, HANDLE,
    WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows::Win32::Storage::FileSystem::{ReadFile, WriteFile};
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows::Win32::System::Pipes::{ConnectNamedPipe, DisconnectNamedPipe, PeekNamedPipe};
use windows::Win32::System::Threading::{CreateEventW, INFINITE, WaitForMultipleObjects};
use windows::core::{Error, Result};

/// How often a waiting call looks at a cancel flag, which only exists while the user waits for a scan.
const CANCEL_CHECK: Duration = Duration::from_millis(100);

#[derive(Debug)]
pub enum PipeError {
    Timeout,
    /// The stop event or the cancel flag was set.
    Stopped,
    /// The other side is gone.
    Closed,
    TooLarge,
    Failed(Error),
}

impl std::fmt::Display for PipeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PipeError::Timeout => f.write_str("no answer in time"),
            PipeError::Stopped => f.write_str("stopped"),
            PipeError::Closed => f.write_str("the connection was closed"),
            PipeError::TooLarge => f.write_str("the message is too large"),
            PipeError::Failed(e) => f.write_str(&e.message()),
        }
    }
}

impl From<Error> for PipeError {
    fn from(error: Error) -> Self {
        let gone = [ERROR_BROKEN_PIPE, ERROR_NO_DATA, ERROR_PIPE_NOT_CONNECTED];
        if gone.iter().any(|c| c.to_hresult() == error.code()) { PipeError::Closed } else { PipeError::Failed(error) }
    }
}

pub fn new_event() -> Result<OwnedHandle> {
    // SAFETY: an unnamed manual-reset event, owned right away.
    unsafe { OwnedHandle::new(CreateEventW(None, true, false, None)?).ok_or_else(Error::from_thread) }
}

/// When a call gives up.
#[derive(Clone, Copy, Default)]
pub struct Limits<'a> {
    pub deadline: Option<Instant>,
    pub stop: Option<&'a OwnedHandle>,
    pub cancel: Option<&'a AtomicBool>,
}

impl Limits<'_> {
    pub fn after(limit: Duration) -> Self {
        Self { deadline: Some(Instant::now() + limit), ..Self::default() }
    }
}

pub struct Pipe {
    handle: OwnedHandle,
    event: OwnedHandle,
}

impl Pipe {
    /// `handle` must have been opened for overlapped use.
    pub fn new(handle: OwnedHandle) -> Result<Self> {
        Ok(Self { handle, event: new_event()? })
    }

    pub fn raw(&self) -> HANDLE {
        self.handle.raw()
    }

    /// Starts an operation and waits for its end. When it gives up, the operation is cancelled and has ended before
    /// this returns, so buffers of the caller are never used afterwards.
    fn run(
        &self,
        limits: &Limits,
        start: impl FnOnce(*mut OVERLAPPED) -> Result<()>,
    ) -> std::result::Result<usize, PipeError> {
        let mut overlapped = OVERLAPPED { hEvent: self.event.raw(), ..Default::default() };
        match start(&mut overlapped) {
            Ok(()) => {}
            Err(e) if e.code() == ERROR_PIPE_CONNECTED.to_hresult() => return Ok(0),
            Err(e) if e.code() == ERROR_IO_PENDING.to_hresult() => {}
            Err(e) => return Err(e.into()),
        }
        let gave_up = self.wait(limits);
        if gave_up.is_some() {
            // SAFETY: cancels only this operation.
            let _ = unsafe { CancelIoEx(self.raw(), Some(&overlapped)) };
        }
        let mut bytes = 0;
        // SAFETY: waits until Windows no longer uses `overlapped` and the buffer.
        let result = unsafe { GetOverlappedResult(self.raw(), &overlapped, &mut bytes, true) };
        match (result, gave_up) {
            // It may have finished just before it was cancelled.
            (Ok(()), _) => Ok(bytes as usize),
            (Err(_), Some(reason)) => Err(reason),
            (Err(e), None) => Err(e.into()),
        }
    }

    fn wait(&self, limits: &Limits) -> Option<PipeError> {
        let handles: Vec<HANDLE> = std::iter::once(self.event.raw()).chain(limits.stop.map(OwnedHandle::raw)).collect();
        loop {
            let left = limits.deadline.map(|d| d.saturating_duration_since(Instant::now()));
            let slice = match (left, limits.cancel) {
                (Some(left), Some(_)) => Some(left.min(CANCEL_CHECK)),
                (None, Some(_)) => Some(CANCEL_CHECK),
                (left, None) => left,
            };
            let milliseconds = slice.map_or(INFINITE, |s| (s.as_millis() as u32).saturating_add(1).min(INFINITE - 1));
            // SAFETY: the handles are owned by `self` and `limits`.
            let result = unsafe { WaitForMultipleObjects(&handles, false, milliseconds) };
            if result == WAIT_OBJECT_0 {
                return None;
            }
            if result != WAIT_TIMEOUT || limits.cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
                return Some(PipeError::Stopped);
            }
            if limits.deadline.is_some_and(|d| Instant::now() >= d) {
                return Some(PipeError::Timeout);
            }
        }
    }

    /// Server side: waits for a client.
    pub fn accept(&self, limits: &Limits) -> std::result::Result<(), PipeError> {
        // SAFETY: `run` keeps the structure alive until the operation ended.
        self.run(limits, |o| unsafe { ConnectNamedPipe(self.raw(), Some(o)) }).map(drop)
    }

    /// Server side: makes the instance ready for the next client.
    pub fn disconnect(&self) -> bool {
        // SAFETY: the handle is valid and no operation is running.
        unsafe { DisconnectNamedPipe(self.raw()) }.is_ok()
    }

    /// Reads up to the end of the line, or of the data.
    pub fn read_line(&self, max: usize, limits: &Limits) -> std::result::Result<String, PipeError> {
        let mut line = Vec::new();
        let mut buffer = vec![0u8; 16 * 1024];
        loop {
            let read = match self.run(limits, |o| {
                // SAFETY: as in `accept`; the buffer also outlives the operation.
                unsafe { ReadFile(self.raw(), Some(&mut buffer), None, Some(o)) }
            }) {
                Ok(read) => read,
                Err(PipeError::Closed) if !line.is_empty() => break,
                Err(e) => return Err(e),
            };
            let end = buffer[..read].iter().position(|b| *b == b'\n');
            line.extend_from_slice(&buffer[..end.unwrap_or(read)]);
            if line.len() > max {
                return Err(PipeError::TooLarge);
            }
            if end.is_some() {
                break;
            }
        }
        let line = String::from_utf8_lossy(&line);
        Ok(line.trim_start_matches('\u{feff}').trim().to_owned())
    }

    pub fn write_line(&self, text: &str, limits: &Limits) -> std::result::Result<(), PipeError> {
        let mut bytes = Vec::with_capacity(text.len() + 1);
        bytes.extend_from_slice(text.as_bytes());
        bytes.push(b'\n');
        let mut rest = &bytes[..];
        while !rest.is_empty() {
            // SAFETY: as in `read_line`.
            let written = self.run(limits, |o| unsafe { WriteFile(self.raw(), Some(rest), None, Some(o)) })?;
            if written == 0 {
                return Err(PipeError::Closed);
            }
            rest = &rest[written..];
        }
        Ok(())
    }

    /// False once the other side closed its end.
    pub fn is_connected(&self) -> bool {
        // SAFETY: without a buffer this only asks for the state.
        unsafe { PeekNamedPipe(self.raw(), None, 0, None, None, None) }.is_ok()
    }
}
