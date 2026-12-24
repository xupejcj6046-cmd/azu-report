//! HTTPS GET with WinHTTP (system proxy and certificates). Plain http only to this
//! computer (tests). Redirects are followed (GitHub sends downloads to its file
//! host), but never from https down to http.

use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};

use sha2::{Digest, Sha256};

pub const TIMEOUT_MS: i32 = 20_000;

#[derive(Debug, PartialEq, Eq)]
pub enum Fail {
    Network,
    Status(u32),
    TooBig,
    Cancelled,
    Write,
}

pub(crate) struct Url {
    pub https: bool,
    pub host: String,
    pub port: u16,
    pub path: String,
}

pub(crate) fn parse_url(u: &str) -> Option<Url> {
    let (https, rest) = match u.strip_prefix("https://") {
        Some(r) => (true, r),
        None => (false, u.strip_prefix("http://")?),
    };
    let (hostport, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    if hostport.is_empty() || hostport.contains('@') {
        return None;
    }
    let (host, port) = match hostport.rsplit_once(':') {
        Some((h, p)) if !h.contains(']') || h.ends_with(']') => (h.to_string(), p.parse().ok()?),
        _ => (hostport.to_string(), if https { 443 } else { 80 }),
    };
    let url = Url { https, host, port, path: path.to_string() };
    // Plain http only to this computer.
    if !url.https && !is_loopback(&url) {
        return None;
    }
    Some(url)
}

fn is_loopback(u: &Url) -> bool {
    matches!(u.host.as_str(), "127.0.0.1" | "localhost" | "[::1]")
}

/// Whole body into memory, at most `max` bytes.
pub fn get_bytes(url: &str, max: usize) -> Result<Vec<u8>, Fail> {
    let mut out = Vec::new();
    let never = AtomicBool::new(false);
    get(url, max as u64, &never, &mut |chunk| {
        out.extend_from_slice(chunk);
        true
    })?;
    Ok(out)
}

/// Streams into `file`, returning (bytes, SHA-256 hex). Stops past `max` bytes.
pub fn get_to_file(
    url: &str,
    max: u64,
    file: &mut std::fs::File,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(u64),
) -> Result<(u64, String), Fail> {
    let mut hasher = Sha256::new();
    let mut total = 0u64;
    let mut write_failed = false;
    get(url, max, cancel, &mut |chunk| {
        hasher.update(chunk);
        total += chunk.len() as u64;
        progress(total);
        if file.write_all(chunk).is_err() {
            write_failed = true;
            return false;
        }
        true
    })?;
    if write_failed {
        return Err(Fail::Write);
    }
    file.sync_all().map_err(|_| Fail::Write)?;
    Ok((total, crate::sign::hex(&hasher.finalize())))
}

#[cfg(windows)]
fn get(url: &str, max: u64, cancel: &AtomicBool, sink: &mut dyn FnMut(&[u8]) -> bool) -> Result<(), Fail> {
    use windows_sys::Win32::Networking::WinHttp::*;
    struct H(*mut core::ffi::c_void);
    impl Drop for H {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { WinHttpCloseHandle(self.0) };
            }
        }
    }
    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }
    let u = parse_url(url).ok_or(Fail::Network)?;
    let direct = is_loopback(&u);
    // SAFETY: plain WinHTTP calls; every buffer outlives the call that uses it and
    // every handle is closed by `H` after its children.
    unsafe {
        let agent = wide("azu-update/1");
        let session = H(WinHttpOpen(
            agent.as_ptr(),
            if direct { WINHTTP_ACCESS_TYPE_NO_PROXY } else { WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY },
            std::ptr::null(),
            std::ptr::null(),
            0,
        ));
        if session.0.is_null() {
            return Err(Fail::Network);
        }
        WinHttpSetTimeouts(session.0, TIMEOUT_MS, TIMEOUT_MS, TIMEOUT_MS, TIMEOUT_MS);
        let host = wide(u.host.trim_start_matches('[').trim_end_matches(']'));
        let connect = H(WinHttpConnect(session.0, host.as_ptr(), u.port, 0));
        if connect.0.is_null() {
            return Err(Fail::Network);
        }
        let verb = wide("GET");
        let path = wide(&u.path);
        let request = H(WinHttpOpenRequest(
            connect.0,
            verb.as_ptr(),
            path.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            if u.https { WINHTTP_FLAG_SECURE } else { 0 },
        ));
        if request.0.is_null() {
            return Err(Fail::Network);
        }
        let mut off: u32 = WINHTTP_DISABLE_COOKIES;
        WinHttpSetOption(request.0, WINHTTP_OPTION_DISABLE_FEATURE, (&mut off as *mut u32).cast(), 4);
        // Redirects: never https → http (also the default, set it anyway).
        let mut policy: u32 = WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP;
        if WinHttpSetOption(request.0, WINHTTP_OPTION_REDIRECT_POLICY, (&mut policy as *mut u32).cast(), 4) == 0 {
            return Err(Fail::Network);
        }
        if WinHttpSendRequest(request.0, std::ptr::null(), 0, std::ptr::null(), 0, 0, 0) == 0
            || WinHttpReceiveResponse(request.0, std::ptr::null_mut()) == 0
        {
            return Err(Fail::Network);
        }
        let mut status: u32 = 0;
        let mut size = 4u32;
        if WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            std::ptr::null(),
            (&mut status as *mut u32).cast(),
            &mut size,
            std::ptr::null_mut(),
        ) == 0
        {
            return Err(Fail::Network);
        }
        if status != 200 {
            return Err(Fail::Status(status));
        }
        let mut buf = vec![0u8; 64 * 1024];
        let mut total: u64 = 0;
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err(Fail::Cancelled);
            }
            let mut read: u32 = 0;
            if WinHttpReadData(request.0, buf.as_mut_ptr().cast(), buf.len() as u32, &mut read) == 0 {
                return Err(Fail::Network);
            }
            if read == 0 {
                return Ok(());
            }
            total += u64::from(read);
            if total > max {
                return Err(Fail::TooBig);
            }
            if !sink(&buf[..read as usize]) {
                return Err(Fail::Write);
            }
        }
    }
}

#[cfg(not(windows))]
fn get(_url: &str, _max: u64, _cancel: &AtomicBool, _sink: &mut dyn FnMut(&[u8]) -> bool) -> Result<(), Fail> {
    Err(Fail::Network)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_https_or_this_computer() {
        assert!(parse_url("https://github.com/o/r/releases/latest/download/azu-update.json").is_some());
        assert!(parse_url("http://127.0.0.1:8799/x").is_some());
        assert!(parse_url("http://github.com/x").is_none());
        assert!(parse_url("http://127.0.0.1.evil.example/x").is_none());
        assert!(parse_url("https://user@github.com/x").is_none());
        assert!(parse_url("ftp://x/y").is_none());
    }

    #[test]
    fn nothing_listening_is_a_network_failure() {
        // Port 9 on this computer: refused at once.
        assert_eq!(get_bytes("http://127.0.0.1:9/x", 10), Err(Fail::Network));
    }
}
