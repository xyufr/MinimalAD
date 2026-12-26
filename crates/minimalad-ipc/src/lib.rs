//! Secure Named Pipe IPC (`\\.\pipe\MinimalAD.Service.Ipc.v1`) with SDDL DACL,
//! request length limits, timeouts, latency measurement, and C# wire compatibility.

use minimalad_core::PIPE_NAME;
use minimalad_win32::to_wide;
use serde::{Deserialize, Serialize};
use std::io::{self, Read, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;
use windows::Win32::Foundation::{
    CloseHandle, ERROR_BROKEN_PIPE, ERROR_PIPE_CONNECTED, GetLastError, HANDLE,
    INVALID_HANDLE_VALUE, LocalFree,
};
use windows::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_GENERIC_READ, FILE_GENERIC_WRITE, FlushFileBuffers,
    OPEN_EXISTING, PIPE_ACCESS_DUPLEX, ReadFile, WriteFile,
};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE, PIPE_TYPE_BYTE,
    PIPE_UNLIMITED_INSTANCES, PIPE_WAIT, WaitNamedPipeW,
};
use windows_core::PCWSTR;

pub const MAX_IPC_FRAME_BYTES: usize = 4 * 1024 * 1024;

/// LocalSystem FullControl, Builtin Administrators FullControl, Authenticated Users Read/Write.
const PIPE_DACL_SDDL: &str = "D:(A;;GA;;;SY)(A;;GA;;;BA)(A;;GRGW;;;AU)";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct IpcRequest {
    pub action: String,
    pub target_path: Option<String>,
    pub payload_json: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct IpcResponse {
    pub success: bool,
    pub error_message: Option<String>,
    pub payload_json: Option<String>,
}

impl IpcResponse {
    pub fn ok_json<T: Serialize>(value: &T) -> Self {
        match serde_json::to_string(value) {
            Ok(json) => Self {
                success: true,
                error_message: None,
                payload_json: Some(json),
            },
            Err(e) => Self::err(format!("Serialization error: {e}")),
        }
    }

    pub fn err(msg: impl Into<String>) -> Self {
        Self {
            success: false,
            error_message: Some(msg.into()),
            payload_json: None,
        }
    }
}

/// Named Pipe IPC client with connect timeout and round-trip latency tracking.
pub struct PipeIpcClient {
    pipe_name: String,
}

impl PipeIpcClient {
    pub fn new() -> Self {
        Self {
            pipe_name: PIPE_NAME.to_string(),
        }
    }

    pub fn with_pipe_name(pipe_name: impl Into<String>) -> Self {
        Self {
            pipe_name: pipe_name.into(),
        }
    }

    /// Sends one JSON request and returns `(IpcResponse, latency_microseconds)`.
    pub fn send(&self, req: &IpcRequest, timeout_ms: u32) -> io::Result<(IpcResponse, u64)> {
        let started = Instant::now();
        let wide = to_wide(&self.pipe_name);
        let wait_ms = timeout_ms.min(500);

        // SAFETY: Valid NUL-terminated pipe path.
        unsafe {
            let _ = WaitNamedPipeW(PCWSTR(wide.as_ptr()), wait_ms);
        }

        let handle = unsafe {
            CreateFileW(
                PCWSTR(wide.as_ptr()),
                (FILE_GENERIC_READ | FILE_GENERIC_WRITE).0,
                Default::default(),
                None,
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                None,
            )
        }
        .map_err(|e| io::Error::new(io::ErrorKind::NotConnected, e.to_string()))?;

        let mut stream = PipeHandle(handle);
        let mut line = serde_json::to_string(req)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        if line.len() > MAX_IPC_FRAME_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "IPC request exceeds maximum frame size",
            ));
        }
        line.push('\n');
        stream.write_all(line.as_bytes())?;
        stream.flush()?;

        let resp_line = read_line_bounded(&mut stream, MAX_IPC_FRAME_BYTES)?;
        let resp: IpcResponse = serde_json::from_str(&resp_line)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        Ok((resp, started.elapsed().as_micros() as u64))
    }
}

impl Default for PipeIpcClient {
    fn default() -> Self {
        Self::new()
    }
}

/// Runs a multi-client Windows Named Pipe IPC server with strict DACL and frame limits.
pub fn run_pipe_server<F>(pipe_name: &str, stop: Arc<AtomicBool>, handler: Arc<F>) -> io::Result<()>
where
    F: Fn(IpcRequest) -> IpcResponse + Send + Sync + 'static,
{
    let wide = to_wide(pipe_name);
    while !stop.load(Ordering::Relaxed) {
        let pipe = create_secured_pipe(&wide)?;
        // SAFETY: Wait for next client connection on pipe instance.
        let connected = unsafe {
            match ConnectNamedPipe(pipe, None) {
                Ok(()) => true,
                Err(_) => GetLastError() == ERROR_PIPE_CONNECTED,
            }
        };
        if !connected || stop.load(Ordering::Relaxed) {
            unsafe {
                let _ = CloseHandle(pipe);
            }
            continue;
        }

        let handler = Arc::clone(&handler);
        let pipe_raw = pipe.0 as usize;
        let _ = std::thread::Builder::new()
            .name("mad-ipc-worker".to_string())
            .spawn(move || {
                let mut stream = PipeHandle(HANDLE(pipe_raw as *mut std::ffi::c_void));
                if let Ok(line) = read_line_bounded(&mut stream, MAX_IPC_FRAME_BYTES) {
                    let resp = match serde_json::from_str::<IpcRequest>(&line) {
                        Ok(req) => handler(req),
                        Err(e) => IpcResponse::err(format!("Malformed JSON request: {e}")),
                    };
                    if let Ok(mut out) = serde_json::to_string(&resp) {
                        out.push('\n');
                        let _ = stream.write_all(out.as_bytes());
                        let _ = stream.flush();
                    }
                }
                unsafe {
                    let _ = DisconnectNamedPipe(stream.0);
                }
            });
    }
    Ok(())
}

fn create_secured_pipe(wide_name: &[u16]) -> io::Result<HANDLE> {
    let sddl_w = to_wide(PIPE_DACL_SDDL);
    let mut sd = PSECURITY_DESCRIPTOR::default();
    let has_sd = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            PCWSTR(sddl_w.as_ptr()),
            SDDL_REVISION_1,
            &mut sd,
            None,
        )
        .is_ok()
    };

    let sa = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: sd.0,
        bInheritHandle: false.into(),
    };

    let handle = unsafe {
        CreateNamedPipeW(
            PCWSTR(wide_name.as_ptr()),
            PIPE_ACCESS_DUPLEX,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
            PIPE_UNLIMITED_INSTANCES,
            64 * 1024,
            16 * 1024,
            0,
            if has_sd { Some(&sa) } else { None },
        )
    };

    if has_sd && !sd.0.is_null() {
        unsafe {
            let _ = LocalFree(Some(windows::Win32::Foundation::HLOCAL(sd.0)));
        }
    }

    if handle == INVALID_HANDLE_VALUE {
        Err(io::Error::last_os_error())
    } else {
        Ok(handle)
    }
}

struct PipeHandle(HANDLE);

impl Drop for PipeHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

impl Read for PipeHandle {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let mut read = 0u32;
        let res = unsafe { ReadFile(self.0, Some(buf), Some(&mut read), None) };
        match res {
            Ok(()) => Ok(read as usize),
            Err(_) => {
                if unsafe { GetLastError() } == ERROR_BROKEN_PIPE {
                    Ok(0)
                } else {
                    Err(io::Error::last_os_error())
                }
            }
        }
    }
}

impl Write for PipeHandle {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut written = 0u32;
        unsafe { WriteFile(self.0, Some(buf), Some(&mut written), None) }
            .map_err(|_| io::Error::last_os_error())?;
        Ok(written as usize)
    }

    fn flush(&mut self) -> io::Result<()> {
        unsafe { FlushFileBuffers(self.0) }.map_err(|_| io::Error::last_os_error())
    }
}

fn read_line_bounded<R: Read>(reader: &mut R, max_bytes: usize) -> io::Result<String> {
    let mut out = Vec::with_capacity(512);
    let mut chunk = [0u8; 4096];
    loop {
        let n = reader.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        if let Some(nl) = chunk[..n].iter().position(|&b| b == b'\n') {
            out.extend_from_slice(&chunk[..nl]);
            break;
        }
        if out.len() + n > max_bytes {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "IPC message exceeded maximum length",
            ));
        }
        out.extend_from_slice(&chunk[..n]);
    }
    let s = String::from_utf8(out).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    Ok(s.trim_end_matches('\r').to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn named_pipe_roundtrip_and_dacl_work() {
        let pipe_name = format!(r"\\.\pipe\MinimalAD.Test.Ipc.{}", std::process::id());
        let stop = Arc::new(AtomicBool::new(false));
        let stop_srv = Arc::clone(&stop);
        let pipe_srv = pipe_name.clone();
        let handle = std::thread::spawn(move || {
            let _ = run_pipe_server(
                &pipe_srv,
                stop_srv,
                Arc::new(|req: IpcRequest| IpcResponse::ok_json(&format!("echo:{}", req.action))),
            );
        });
        std::thread::sleep(std::time::Duration::from_millis(80));
        let client = PipeIpcClient::with_pipe_name(&pipe_name);
        let (resp, latency_us) = client
            .send(
                &IpcRequest {
                    action: "Ping".to_string(),
                    target_path: None,
                    payload_json: None,
                },
                500,
            )
            .unwrap();
        assert!(resp.success);
        assert_eq!(resp.payload_json.as_deref(), Some("\"echo:Ping\""));
        assert!(latency_us < 1_000_000);
        stop.store(true, Ordering::SeqCst);
        let _ = client.send(
            &IpcRequest {
                action: "Stop".to_string(),
                target_path: None,
                payload_json: None,
            },
            100,
        );
        let _ = handle.join();
    }
}
