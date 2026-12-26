//! HTTPS downloads through WinHTTP, which uses the proxy and certificate settings of Windows.

use std::ffi::c_void;

use minimalad_win32::{from_wide, wide};
use windows::Win32::Networking::WinHttp::*;
use windows::core::{Error, PCWSTR, w};

use crate::{Result, UpdateError};

/// The answer to a request, read piece by piece.
pub trait Body {
    /// Returns 0 at the end.
    fn read(&mut self, buffer: &mut [u8]) -> Result<usize>;
}

/// Lets tests replace the network.
pub trait Transport: Send + Sync {
    fn get(&self, url: &str) -> Result<Box<dyn Body>>;
}

/// The real network. Only `https://` addresses, also after redirects.
pub struct WinHttp;

const TIMEOUT_MS: i32 = 15_000;

struct Handle(*mut c_void);

impl Handle {
    fn new(raw: *mut c_void) -> Result<Self> {
        if raw.is_null() { Err(network_error(Error::from_thread())) } else { Ok(Self(raw)) }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: the handle is owned and closed exactly once.
        let _ = unsafe { WinHttpCloseHandle(self.0) };
    }
}

fn network_error(e: Error) -> UpdateError {
    let code = e.code().0 as u32 & 0xFFFF;
    UpdateError::Network(match code {
        12002 => "The connection to GitHub timed out.".into(),
        12007 | 12029 | 12030 => "GitHub cannot be reached. Check the internet connection.".into(),
        12175 => "The secure connection to GitHub could not be verified.".into(),
        // Windows has no system text for the other WinHTTP errors.
        12000..=12999 => format!("The network request failed (WinHTTP error {code})."),
        _ => e.message(),
    })
}

/// Fields are dropped in this order: request, connection, session.
struct Response {
    request: Handle,
    _connection: Handle,
    _session: Handle,
}

// SAFETY: the handles are only used by the thread that owns the value.
unsafe impl Send for Response {}

/// Splits `https://host/path`. Other schemes, ports and user names are refused: GitHub uses none of them.
fn split_url(url: &str) -> Option<(&str, &str)> {
    let rest = url.strip_prefix("https://")?;
    let (host, path) = rest.split_at(rest.find('/')?);
    let plain = !host.is_empty() && host.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-');
    (plain && path.bytes().all(|b| b.is_ascii_graphic())).then_some((host, path))
}

impl Transport for WinHttp {
    fn get(&self, url: &str) -> Result<Box<dyn Body>> {
        let (host, path) = split_url(url).ok_or_else(|| UpdateError::Invalid("Unexpected address.".into()))?;
        let (host, path) = (wide(host), wide(path));
        // GitHub rejects requests without a user agent. It carries no version and nothing about the user.
        // SAFETY: all strings are null-terminated and outlive the calls; every handle is owned right away.
        let response = unsafe {
            let session = Handle::new(WinHttpOpen(
                w!("MinimalAD"),
                WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                PCWSTR::null(),
                PCWSTR::null(),
                0,
            ))?;
            WinHttpSetTimeouts(session.0, TIMEOUT_MS, TIMEOUT_MS, TIMEOUT_MS, TIMEOUT_MS).map_err(network_error)?;
            let modern = WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2 | WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_3;
            let tls12 = WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2;
            WinHttpSetOption(Some(session.0), WINHTTP_OPTION_SECURE_PROTOCOLS, Some(&modern.to_ne_bytes()))
                .or_else(|_| {
                    WinHttpSetOption(Some(session.0), WINHTTP_OPTION_SECURE_PROTOCOLS, Some(&tls12.to_ne_bytes()))
                })
                .map_err(network_error)?;
            let connection = Handle::new(WinHttpConnect(session.0, PCWSTR(host.as_ptr()), 443, 0))?;
            let request = Handle::new(WinHttpOpenRequest(
                connection.0,
                w!("GET"),
                PCWSTR(path.as_ptr()),
                PCWSTR::null(),
                PCWSTR::null(),
                std::ptr::null(),
                WINHTTP_FLAG_SECURE,
            ))?;
            let policy = WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP.to_ne_bytes();
            WinHttpSetOption(Some(request.0), WINHTTP_OPTION_REDIRECT_POLICY, Some(&policy)).map_err(network_error)?;
            let cookies = WINHTTP_DISABLE_COOKIES.to_ne_bytes();
            WinHttpSetOption(Some(request.0), WINHTTP_OPTION_DISABLE_FEATURE, Some(&cookies)).map_err(network_error)?;
            WinHttpSendRequest(request.0, None, None, 0, 0, 0).map_err(network_error)?;
            WinHttpReceiveResponse(request.0, std::ptr::null_mut()).map_err(network_error)?;
            Response { request, _connection: connection, _session: session }
        };
        response.check()?;
        Ok(Box::new(response))
    }
}

impl Response {
    fn check(&self) -> Result<()> {
        let (mut status, mut size) = (0u32, 4u32);
        // SAFETY: with FLAG_NUMBER the answer is one u32, which `size` says.
        unsafe {
            WinHttpQueryHeaders(
                self.request.0,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                PCWSTR::null(),
                Some((&raw mut status).cast()),
                &mut size,
                std::ptr::null_mut(),
            )
        }
        .map_err(network_error)?;
        match status {
            200 => {}
            403 | 429 => {
                return Err(UpdateError::Network("GitHub limits the number of requests. Try again later.".into()));
            }
            _ => return Err(UpdateError::Network(format!("GitHub answered with HTTP {status}."))),
        }
        let mut url = vec![0u16; 8192];
        let mut size = (url.len() * 2) as u32;
        // SAFETY: `size` is the size of the buffer in bytes.
        unsafe { WinHttpQueryOption(self.request.0, WINHTTP_OPTION_URL, Some(url.as_mut_ptr().cast()), &mut size) }
            .map_err(network_error)?;
        // The redirect policy already prevents this; it is checked because everything else relies on it.
        if from_wide(&url).to_ascii_lowercase().starts_with("https://") {
            Ok(())
        } else {
            Err(UpdateError::Invalid("The download left the secure connection.".into()))
        }
    }
}

impl Body for Response {
    fn read(&mut self, buffer: &mut [u8]) -> Result<usize> {
        let mut read = 0;
        let length = u32::try_from(buffer.len()).unwrap_or(u32::MAX);
        // SAFETY: `length` never exceeds the buffer.
        unsafe { WinHttpReadData(self.request.0, buffer.as_mut_ptr().cast(), length, &mut read) }
            .map_err(network_error)?;
        Ok(read as usize)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_plain_https_addresses_only() {
        assert_eq!(split_url("https://github.com/a/b?c=1"), Some(("github.com", "/a/b?c=1")));
        for url in [
            "http://github.com/a",
            "https://github.com",
            "https://user@github.com/a",
            "https://github.com:8443/a",
            "https:///a",
            "https://github.com/a b",
        ] {
            assert_eq!(split_url(url), None, "{url}");
            assert!(WinHttp.get(url).is_err());
        }
    }

    /// Needs the network, so it is not part of the normal run: `cargo test -p minimalad-update -- --ignored`.
    #[test]
    #[ignore = "uses the network"]
    fn reads_the_real_release_list() {
        let mut body = WinHttp.get(crate::release::RELEASES_URL).unwrap();
        let (mut text, mut buffer) = (Vec::new(), vec![0u8; 65536]);
        loop {
            match body.read(&mut buffer).unwrap() {
                0 => break,
                read => text.extend_from_slice(&buffer[..read]),
            }
        }
        let text = String::from_utf8(text).unwrap();
        assert!(crate::AppRelease::parse_list(&text, crate::Version::new(1, 0, 0)).unwrap().is_some());
        // Downloads are redirected to another host, like this page.
        let mut page = WinHttp.get("https://github.com/xyufr/MinimalAD/releases/latest").unwrap();
        assert!(page.read(&mut buffer).unwrap() > 0);
        assert!(matches!(
            WinHttp.get("https://api.github.com/repos/xyufr/MinimalAD/releases/tags/none"),
            Err(UpdateError::Network(_))
        ));
    }
}
