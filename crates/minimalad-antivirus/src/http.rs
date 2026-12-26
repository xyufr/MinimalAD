//! Downloads over HTTPS with WinHTTP, which uses the proxy and the certificates of Windows.

use std::ffi::c_void;
use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use minimalad_win32::wide;
use windows::Win32::Networking::WinHttp::*;
use windows::core::{Error, PCWSTR, PWSTR};

const TOTAL_LIMIT: Duration = Duration::from_secs(5 * 60);

struct Handle(*mut c_void);

impl Handle {
    fn new(handle: *mut c_void) -> Result<Self, String> {
        if handle.is_null() { Err(message(Error::from_thread())) } else { Ok(Self(handle)) }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: a valid WinHTTP handle, closed once.
        let _ = unsafe { WinHttpCloseHandle(self.0) };
    }
}

/// WinHTTP errors have no text in the system table, so at least give the number.
fn message(error: Error) -> String {
    let code = error.code().0 as u32 & 0xffff;
    match code {
        12002 => "The server did not answer in time".into(),
        12007 => "The server name could not be resolved".into(),
        12029 | 12030 => "Could not connect to the server".into(),
        12175 => "The secure connection could not be established".into(),
        12000..=12999 => format!("Network error {code}"),
        _ => error.message(),
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Url {
    pub host: String,
    pub port: u16,
    pub secure: bool,
    /// Path and query.
    pub target: String,
}

impl Url {
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        let mut units = wide(text);
        let length = units.len() - 1;
        let mut parts = URL_COMPONENTS {
            dwStructSize: size_of::<URL_COMPONENTS>() as u32,
            dwHostNameLength: u32::MAX,
            dwUrlPathLength: u32::MAX,
            dwExtraInfoLength: u32::MAX,
            dwUserNameLength: u32::MAX,
            ..Default::default()
        };
        // SAFETY: the parts point into `units`, which stays alive until they are copied below.
        unsafe { WinHttpCrackUrl(&units[..length], 0, &mut parts) }.ok()?;
        let copy = |start: PWSTR, length: u32| {
            if start.is_null() {
                return String::new();
            }
            // SAFETY: WinHttpCrackUrl returned this range inside `units`.
            String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(start.0, length as usize) })
        };
        let host = copy(parts.lpszHostName, parts.dwHostNameLength);
        let path = copy(parts.lpszUrlPath, parts.dwUrlPathLength);
        let query = copy(parts.lpszExtraInfo, parts.dwExtraInfoLength);
        let query = query.split('#').next().unwrap_or_default();
        let has_user = parts.dwUserNameLength > 0 && !parts.lpszUserName.is_null();
        units.clear();
        let web = [WINHTTP_INTERNET_SCHEME_HTTP, WINHTTP_INTERNET_SCHEME_HTTPS].contains(&parts.nScheme);
        if !web || host.is_empty() || has_user {
            return None;
        }
        Some(Self {
            secure: parts.nScheme == WINHTTP_INTERNET_SCHEME_HTTPS,
            port: parts.nPort,
            target: format!("{}{query}", if path.is_empty() { "/" } else { &path }),
            host,
        })
    }

    /// Signatures decide which files are removed, so nobody on the way may change them. Plain HTTP is only fine
    /// inside this PC.
    pub fn is_safe(&self) -> bool {
        self.secure || ["localhost", "127.0.0.1", "[::1]", "::1"].contains(&self.host.as_str())
    }

    /// The last part of the path.
    pub fn file_name(&self) -> &str {
        self.target.split(['?', '#']).next().and_then(|path| path.rsplit('/').next()).unwrap_or_default()
    }
}

/// Writes the content of `url` to `out`, up to `limit` bytes.
pub fn download(url: &Url, out: &mut dyn Write, limit: u64, cancel: &AtomicBool) -> Result<u64, String> {
    let started = Instant::now();
    let (agent, host, target) = (wide("MinimalAD"), wide(&url.host), wide(&url.target));
    let flags = if url.secure { WINHTTP_FLAG_SECURE } else { WINHTTP_OPEN_REQUEST_FLAGS(0) };
    // SAFETY: every string is null-terminated and outlives its call; the handles are owned and closed in reverse
    // order; each buffer is passed with its size.
    unsafe {
        let session = Handle::new(WinHttpOpen(
            PCWSTR(agent.as_ptr()),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        ))?;
        WinHttpSetTimeouts(session.0, 15_000, 15_000, 30_000, 30_000).map_err(message)?;
        let connection = Handle::new(WinHttpConnect(session.0, PCWSTR(host.as_ptr()), url.port, 0))?;
        let request = Handle::new(WinHttpOpenRequest(
            connection.0,
            windows::core::w!("GET"),
            PCWSTR(target.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            flags,
        ))?;
        // Never answer a server's question for a login with the account of this PC.
        WinHttpSetOption(
            Some(request.0),
            WINHTTP_OPTION_AUTOLOGON_POLICY,
            Some(&WINHTTP_AUTOLOGON_SECURITY_LEVEL_HIGH.to_le_bytes()),
        )
        .map_err(message)?;
        WinHttpSendRequest(request.0, None, None, 0, 0, 0).map_err(message)?;
        WinHttpReceiveResponse(request.0, std::ptr::null_mut()).map_err(message)?;
        let status = number_header(&request, WINHTTP_QUERY_STATUS_CODE).unwrap_or(0);
        if status != 200 {
            return Err(format!("The server answered with status {status}"));
        }
        if number_header(&request, WINHTTP_QUERY_CONTENT_LENGTH).is_some_and(|length| u64::from(length) > limit) {
            return Err(too_large(limit));
        }
        let mut buffer = vec![0u8; 64 * 1024];
        let mut total = 0;
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err("Cancelled".into());
            }
            if started.elapsed() > TOTAL_LIMIT {
                return Err("The download took too long".into());
            }
            let mut read = 0;
            WinHttpReadData(request.0, buffer.as_mut_ptr().cast(), buffer.len() as u32, &mut read).map_err(message)?;
            if read == 0 {
                return Ok(total);
            }
            total += u64::from(read);
            if total > limit {
                return Err(too_large(limit));
            }
            out.write_all(&buffer[..read as usize]).map_err(|e| e.to_string())?;
        }
    }
}

fn too_large(limit: u64) -> String {
    format!("The file is larger than {} MB", limit / (1024 * 1024))
}

fn number_header(request: &Handle, header: u32) -> Option<u32> {
    let (mut value, mut size) = (0u32, size_of::<u32>() as u32);
    // SAFETY: with the number flag the result is one 32-bit value.
    unsafe {
        WinHttpQueryHeaders(
            request.0,
            header | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some((&raw mut value).cast()),
            &mut size,
            std::ptr::null_mut(),
        )
    }
    .ok()?;
    Some(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_addresses() {
        let url = Url::parse("https://example.org/feeds/daily.hsb?x=1#top").unwrap();
        assert_eq!((url.host.as_str(), url.port, url.secure), ("example.org", 443, true));
        assert_eq!((url.target.as_str(), url.file_name()), ("/feeds/daily.hsb?x=1", "daily.hsb"));
        assert!(url.is_safe());
        assert_eq!(Url::parse("https://example.org").unwrap().file_name(), "");
        assert!(!Url::parse("http://example.org/a.hsb").unwrap().is_safe());
        assert!(!Url::parse("http://localhost.example.org/a.hsb").unwrap().is_safe());
        assert!(Url::parse("http://127.0.0.1:81/a.hsb").unwrap().is_safe());
        for bad in
            ["", "example.org/a", r"C:\a.hsb", "ftp://example.org/a", "file:///c:/a", "https://u:p@example.org/a"]
        {
            assert!(Url::parse(bad).is_none(), "{bad}");
        }
    }
}
