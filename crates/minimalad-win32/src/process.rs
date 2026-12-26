//! Information about processes, and starting them.

use std::path::{Path, PathBuf};

use windows::Win32::Foundation::{ERROR_CANCELLED, WAIT_OBJECT_0};
use windows::Win32::Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation};
use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX};
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Shell::{SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW};
use windows::Win32::UI::WindowsAndMessaging::{SW_HIDE, SW_SHOWNORMAL};
use windows::core::{Error, PCWSTR, PWSTR, Result, w};

use crate::handle::OwnedHandle;
use crate::strings::wide;

pub fn is_elevated() -> bool {
    let mut token = Default::default();
    // SAFETY: the current process pseudo handle is always valid; the token is owned below.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) }.is_err() {
        return false;
    }
    // SAFETY: the token was just opened for this function alone.
    let Some(token) = (unsafe { OwnedHandle::new(token) }) else { return false };
    let mut elevation = TOKEN_ELEVATION::default();
    let mut size = 0;
    // SAFETY: the buffer is exactly the structure this information class returns.
    let read = unsafe {
        GetTokenInformation(
            token.raw(),
            TokenElevation,
            Some((&raw mut elevation).cast()),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut size,
        )
    };
    read.is_ok() && elevation.TokenIsElevated != 0
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MemoryUse {
    pub private_bytes: u64,
    pub working_set: u64,
    pub peak_private_bytes: u64,
    pub peak_working_set: u64,
}

pub fn own_memory() -> MemoryUse {
    let mut counters = PROCESS_MEMORY_COUNTERS_EX::default();
    let size = size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
    // SAFETY: the extended structure starts with the basic one, and its real size is passed.
    let read = unsafe {
        GetProcessMemoryInfo(GetCurrentProcess(), (&raw mut counters).cast::<PROCESS_MEMORY_COUNTERS>(), size)
    };
    if read.is_err() {
        return MemoryUse::default();
    }
    MemoryUse {
        private_bytes: counters.PrivateUsage as u64,
        working_set: counters.WorkingSetSize as u64,
        peak_private_bytes: counters.PeakPagefileUsage as u64,
        peak_working_set: counters.PeakWorkingSetSize as u64,
    }
}

/// Full path of a running process, when it may be queried.
pub fn image_path(pid: u32) -> Option<PathBuf> {
    // SAFETY: the returned handle is owned right away.
    let process =
        unsafe { OwnedHandle::new(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?) }?;
    let mut buffer = vec![0u16; 32_768];
    let mut length = buffer.len() as u32;
    // SAFETY: `length` is the size of the buffer.
    unsafe {
        QueryFullProcessImageNameW(process.raw(), PROCESS_NAME_WIN32, PWSTR(buffer.as_mut_ptr()), &mut length)
    }
    .ok()?;
    Some(PathBuf::from(String::from_utf16_lossy(&buffer[..length as usize])))
}

#[derive(Debug)]
pub enum LaunchError {
    /// The user said no to the administrator prompt.
    Declined,
    Failed(Error),
}

impl std::fmt::Display for LaunchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LaunchError::Declined => f.write_str("The administrator prompt was declined."),
            LaunchError::Failed(e) => write!(f, "{}", e.message()),
        }
    }
}

impl std::error::Error for LaunchError {}

/// A process started by [`run_elevated`].
#[derive(Debug)]
pub struct Child(OwnedHandle);

impl Child {
    /// Waits for the end. `None` when it is still running after `timeout_ms`.
    pub fn wait(&self, timeout_ms: u32) -> Option<u32> {
        // SAFETY: the handle is owned and has SYNCHRONIZE access from ShellExecuteEx.
        if unsafe { WaitForSingleObject(self.0.raw(), timeout_ms) } != WAIT_OBJECT_0 {
            return None;
        }
        let mut code = 0;
        // SAFETY: as above.
        unsafe { GetExitCodeProcess(self.0.raw(), &mut code) }.ok()?;
        Some(code)
    }
}

/// Starts a program with administrator rights, which shows the UAC prompt.
pub fn run_elevated(program: &Path, arguments: &str, hidden: bool) -> std::result::Result<Child, LaunchError> {
    let (file, arguments) = (wide(program), wide(arguments));
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
        lpVerb: w!("runas"),
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: PCWSTR(arguments.as_ptr()),
        nShow: if hidden { SW_HIDE.0 } else { SW_SHOWNORMAL.0 },
        ..Default::default()
    };
    // SAFETY: every pointer in `info` outlives the call.
    let started: Result<()> = unsafe { ShellExecuteExW(&mut info) };
    match started {
        // SAFETY: SEE_MASK_NOCLOSEPROCESS hands the process handle over to the caller.
        Ok(()) => unsafe { OwnedHandle::new(info.hProcess) }
            .map(Child)
            .ok_or_else(|| LaunchError::Failed(Error::from_thread())),
        Err(e) if e.code() == ERROR_CANCELLED.to_hresult() => Err(LaunchError::Declined),
        Err(e) => Err(LaunchError::Failed(e)),
    }
}

/// Quotes one argument so that `CommandLineToArgvW` gives it back unchanged.
pub fn quote_argument(argument: &str) -> String {
    if !argument.is_empty() && !argument.contains([' ', '\t', '"']) {
        return argument.to_owned();
    }
    let mut quoted = String::from("\"");
    let mut backslashes = 0;
    for c in argument.chars() {
        match c {
            '\\' => backslashes += 1,
            '"' => {
                quoted.extend(std::iter::repeat_n('\\', backslashes * 2 + 1));
                quoted.push('"');
                backslashes = 0;
            }
            _ => {
                quoted.extend(std::iter::repeat_n('\\', backslashes));
                quoted.push(c);
                backslashes = 0;
            }
        }
    }
    quoted.extend(std::iter::repeat_n('\\', backslashes * 2));
    quoted.push('"');
    quoted
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_like_the_c_runtime_reads() {
        assert_eq!(quote_argument("plain"), "plain");
        assert_eq!(quote_argument(""), "\"\"");
        assert_eq!(quote_argument(r"C:\a b\"), r#""C:\a b\\""#);
        assert_eq!(quote_argument(r#"say "hi""#), r#""say \"hi\"""#);
    }

    #[test]
    fn reads_this_process() {
        assert!(own_memory().private_bytes > 100_000);
        assert_eq!(image_path(std::process::id()), std::env::current_exe().ok());
    }
}
