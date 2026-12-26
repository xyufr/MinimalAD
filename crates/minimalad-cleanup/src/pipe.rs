//! A pipe between the program and its elevated copy. Both ends can read and write at the same time, and every wait ends.

use std::io;
use std::time::{Duration, Instant};

use minimalad_win32::{OwnedHandle, wide};
use windows::Win32::Foundation::{
    ERROR_BROKEN_PIPE, ERROR_FILE_NOT_FOUND, ERROR_IO_PENDING, ERROR_NO_DATA, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED,
    GENERIC_READ, GENERIC_WRITE, HANDLE, WAIT_OBJECT_0,
};
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows::Win32::System::Pipes::{ConnectNamedPipe, CreateNamedPipeW, PIPE_REJECT_REMOTE_CLIENTS};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::core::{Error, PCWSTR, Result};

const BUFFER: usize = 4096;

pub(crate) struct Pipe(OwnedHandle);

/// Reading or connecting that Windows may still be working on. Owns the memory that Windows writes to.
struct Operation<'a> {
    pipe: &'a Pipe,
    event: OwnedHandle,
    /// Windows keeps the addresses, so these must not move.
    overlapped: Box<OVERLAPPED>,
    buffer: Box<[u8; BUFFER]>,
    pending: bool,
}

impl<'a> Operation<'a> {
    fn new(pipe: &'a Pipe) -> Result<Self> {
        // SAFETY: a new event without a name, owned right away.
        let event = unsafe { OwnedHandle::new(CreateEventW(None, true, false, PCWSTR::null())?) }
            .ok_or_else(Error::from_thread)?;
        let overlapped = Box::new(OVERLAPPED { hEvent: event.raw(), ..Default::default() });
        Ok(Self { pipe, event, overlapped, buffer: Box::new([0; BUFFER]), pending: false })
    }

    /// Remembers whether Windows still uses the memory.
    fn started(mut self, result: Result<()>) -> Result<Self> {
        match result {
            Ok(()) => self.pending = true, // Done already, but the result is fetched the same way.
            Err(e) if e.code() == ERROR_IO_PENDING.to_hresult() => self.pending = true,
            Err(e) => return Err(e),
        }
        Ok(self)
    }

    fn is_done(&self, timeout: Duration) -> bool {
        // SAFETY: the event is owned.
        unsafe { WaitForSingleObject(self.event.raw(), timeout.as_millis() as u32) == WAIT_OBJECT_0 }
    }

    /// Waits for the end and returns the number of bytes.
    fn finish(&mut self) -> Result<usize> {
        let mut count = 0;
        // SAFETY: the operation was started with this structure, which has not moved.
        let result = unsafe { GetOverlappedResult(self.pipe.0.raw(), &*self.overlapped, &mut count, true) };
        self.pending = false;
        result.map(|()| count as usize)
    }
}

impl Drop for Operation<'_> {
    fn drop(&mut self) {
        if self.pending {
            // SAFETY: Windows must let go of the memory before it is freed, so this cancels and waits.
            let _ = unsafe { CancelIoEx(self.pipe.0.raw(), Some(&*self.overlapped)) };
            let _ = self.finish();
        }
    }
}

impl Pipe {
    /// Creates the end that waits. Fails when the name is taken.
    pub fn create(name: &str) -> Result<Self> {
        let name = wide(name);
        // SAFETY: the name is null-terminated and the handle is owned right away.
        unsafe {
            let handle = CreateNamedPipeW(
                PCWSTR(name.as_ptr()),
                PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED | FILE_FLAG_FIRST_PIPE_INSTANCE,
                PIPE_REJECT_REMOTE_CLIENTS,
                1,
                BUFFER as u32,
                BUFFER as u32,
                0,
                None,
            );
            OwnedHandle::new(handle).map(Self).ok_or_else(Error::from_thread)
        }
    }

    /// Waits for the other end until it is there, `give_up` says so or the time is over.
    pub fn accept(&self, timeout: Duration, give_up: impl Fn() -> bool) -> Result<bool> {
        let start = Instant::now();
        let mut operation = Operation::new(self)?;
        // SAFETY: the structure lives in the operation until Windows is done with it.
        let result = unsafe { ConnectNamedPipe(self.0.raw(), Some(&mut *operation.overlapped)) };
        // The other side may have come before this call, and may even be gone again. What it wrote can still be read.
        let was_here = |e: &Error| [ERROR_PIPE_CONNECTED, ERROR_NO_DATA].iter().any(|c| c.to_hresult() == e.code());
        if result.as_ref().is_err_and(was_here) {
            return Ok(true);
        }
        let mut operation = operation.started(result)?;
        loop {
            // Asked first, because the other side may connect and end between the two questions.
            let last = give_up() || start.elapsed() >= timeout;
            if operation.is_done(if last { Duration::ZERO } else { Duration::from_millis(100) }) {
                return operation.finish().map(|_| true);
            }
            if last {
                return Ok(false);
            }
        }
    }

    /// Connects to the other end as someone it cannot act as, so that it cannot borrow administrator rights.
    pub fn connect(name: &str, timeout: Duration) -> Result<Self> {
        let start = Instant::now();
        let name = wide(name);
        loop {
            // SAFETY: the name is null-terminated and the handle is owned right away.
            let result = unsafe {
                CreateFileW(
                    PCWSTR(name.as_ptr()),
                    (GENERIC_READ | GENERIC_WRITE).0,
                    FILE_SHARE_NONE,
                    None,
                    OPEN_EXISTING,
                    FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_ANONYMOUS,
                    None,
                )
                .map(|h| OwnedHandle::new(h))
            };
            match result {
                Ok(handle) => return handle.map(Self).ok_or_else(Error::from_thread),
                Err(e)
                    if start.elapsed() < timeout
                        && [ERROR_FILE_NOT_FOUND, ERROR_PIPE_BUSY].iter().any(|c| c.to_hresult() == e.code()) =>
                {
                    std::thread::sleep(Duration::from_millis(50));
                }
                Err(e) => return Err(e),
            }
        }
    }

    /// Writes everything, waiting as long as the other side takes to read it.
    pub fn write(&self, data: &[u8]) -> Result<()> {
        for part in data.chunks(BUFFER) {
            let mut operation = Operation::new(self)?;
            operation.buffer[..part.len()].copy_from_slice(part);
            // SAFETY: the buffer and the structure live in the operation until Windows is done with them.
            let result = unsafe {
                WriteFile(self.0.raw(), Some(&operation.buffer[..part.len()]), None, Some(&mut *operation.overlapped))
            };
            operation.started(result)?.finish()?;
        }
        Ok(())
    }

    pub fn reader(&self) -> Result<Reader<'_>> {
        Ok(Reader { pipe: self, operation: None })
    }

    pub fn raw(&self) -> HANDLE {
        self.0.raw()
    }
}

pub(crate) enum Read {
    Data(Vec<u8>),
    /// Nothing yet; ask again.
    Nothing,
    End,
}

/// Reads in the background, so that the thread can look at other things in between.
pub(crate) struct Reader<'a> {
    pipe: &'a Pipe,
    operation: Option<Operation<'a>>,
}

impl Reader<'_> {
    pub fn read(&mut self, timeout: Duration) -> io::Result<Read> {
        let mut operation = match self.operation.take() {
            Some(operation) => operation,
            None => {
                let mut operation = Operation::new(self.pipe)?;
                // SAFETY: the buffer and the structure live in the operation until Windows is done with them.
                let result = unsafe {
                    ReadFile(self.pipe.raw(), Some(&mut operation.buffer[..]), None, Some(&mut *operation.overlapped))
                };
                match operation.started(result) {
                    Err(e) if e.code() == ERROR_BROKEN_PIPE.to_hresult() => return Ok(Read::End),
                    result => result?,
                }
            }
        };
        if !operation.is_done(timeout) {
            self.operation = Some(operation);
            return Ok(Read::Nothing);
        }
        match operation.finish() {
            Ok(0) => Ok(Read::End),
            Ok(count) => Ok(Read::Data(operation.buffer[..count].to_vec())),
            Err(e) if e.code() == ERROR_BROKEN_PIPE.to_hresult() => Ok(Read::End),
            Err(e) => Err(e.into()),
        }
    }
}
