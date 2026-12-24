//! POST one report. Windows uses WinHTTP (system proxy and certificates, no
//! extra TLS library). 10 second timeout on every step.

use crate::report::Report;

pub const TIMEOUT_MS: u32 = 10_000;

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Stored (or deliberately ignored by the server): remove from queue.
    Done,
    /// The server refused the content: remove from queue, never retry.
    Rejected(u32),
    /// Network trouble or server error: keep for next start.
    Retry,
}

pub fn classify(status: u32) -> Outcome {
    match status {
        200..=299 => Outcome::Done,
        400..=499 if status != 408 && status != 429 => Outcome::Rejected(status),
        _ => Outcome::Retry,
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Url {
    pub https: bool,
    pub host: String,
    pub port: u16,
    pub path: String,
}

pub fn parse_url(u: &str) -> Option<Url> {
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
    Some(Url { https, host, port, path: path.to_string() })
}

/// A test override must point at this computer.
pub fn is_loopback(u: &str) -> bool {
    parse_url(u).is_some_and(|x| matches!(x.host.as_str(), "127.0.0.1" | "localhost" | "[::1]"))
}

pub fn send(endpoint: &str, r: &Report) -> Outcome {
    if r.validate().is_err() {
        return Outcome::Rejected(0);
    }
    let Some(url) = parse_url(endpoint) else { return Outcome::Retry };
    // Plain http only to this computer.
    if !url.https && !is_loopback(endpoint) {
        return Outcome::Retry;
    }
    // A test server on this computer is reached directly, never via a proxy.
    match post(&url, r.to_json().as_bytes(), is_loopback(endpoint)) {
        Some(status) => classify(status),
        None => Outcome::Retry,
    }
}

#[cfg(windows)]
fn post(url: &Url, body: &[u8], direct: bool) -> Option<u32> {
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
    unsafe {
        let agent = wide("azu-report/1");
        let session = H(WinHttpOpen(
            agent.as_ptr(),
            if direct { WINHTTP_ACCESS_TYPE_NO_PROXY } else { WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY },
            std::ptr::null(),
            std::ptr::null(),
            0,
        ));
        if session.0.is_null() {
            return None;
        }
        let t = TIMEOUT_MS as i32;
        WinHttpSetTimeouts(session.0, t, t, t, t);
        let host = wide(url.host.trim_start_matches('[').trim_end_matches(']'));
        let connect = H(WinHttpConnect(session.0, host.as_ptr(), url.port, 0));
        if connect.0.is_null() {
            return None;
        }
        let verb = wide("POST");
        let path = wide(&url.path);
        let request = H(WinHttpOpenRequest(
            connect.0,
            verb.as_ptr(),
            path.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            if url.https { WINHTTP_FLAG_SECURE } else { 0 },
        ));
        if request.0.is_null() {
            return None;
        }
        // No cookies, no automatic redirects to somewhere else.
        let mut off: u32 = WINHTTP_DISABLE_COOKIES | WINHTTP_DISABLE_REDIRECTS;
        // If that cannot be switched off, nothing is sent.
        if WinHttpSetOption(
            request.0,
            WINHTTP_OPTION_DISABLE_FEATURE,
            (&mut off as *mut u32).cast(),
            std::mem::size_of::<u32>() as u32,
        ) == 0
        {
            return None;
        }
        let headers = wide("Content-Type: application/json\r\n");
        if WinHttpSendRequest(
            request.0,
            headers.as_ptr(),
            u32::MAX,
            body.as_ptr().cast(),
            body.len() as u32,
            body.len() as u32,
            0,
        ) == 0
        {
            return None;
        }
        if WinHttpReceiveResponse(request.0, std::ptr::null_mut()) == 0 {
            return None;
        }
        let mut status: u32 = 0;
        let mut size = std::mem::size_of::<u32>() as u32;
        if WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            std::ptr::null(),
            (&mut status as *mut u32).cast(),
            &mut size,
            std::ptr::null_mut(),
        ) == 0
        {
            return None;
        }
        Some(status)
    }
}

#[cfg(not(windows))]
fn post(_url: &Url, _body: &[u8], _direct: bool) -> Option<u32> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls() {
        assert_eq!(
            parse_url("https://azu-report.x.workers.dev/v1/report"),
            Some(Url { https: true, host: "azu-report.x.workers.dev".into(), port: 443, path: "/v1/report".into() })
        );
        assert_eq!(
            parse_url("http://127.0.0.1:8787/v1/report"),
            Some(Url { https: false, host: "127.0.0.1".into(), port: 8787, path: "/v1/report".into() })
        );
        assert!(parse_url("ftp://x").is_none());
        assert!(parse_url("https://user@x/").is_none());
        assert!(is_loopback("http://localhost:8787/v1/report"));
        assert!(!is_loopback("http://example.com/v1/report"));
        assert!(!is_loopback("http://127.0.0.1.example.com/v1/report"));
    }

    #[test]
    fn status_classes() {
        assert_eq!(classify(204), Outcome::Done);
        assert_eq!(classify(400), Outcome::Rejected(400));
        assert_eq!(classify(413), Outcome::Rejected(413));
        assert_eq!(classify(429), Outcome::Retry);
        assert_eq!(classify(500), Outcome::Retry);
    }

    #[test]
    fn plain_http_only_to_loopback() {
        let r = crate::report::build("AzuMeowClean", "1.0.0", "panic", "E0000", "", "", &crate::report::Hardware::unknown()).unwrap();
        // Nothing listens on this address; the point is that it is refused before connecting.
        assert_eq!(send("http://example.com/v1/report", &r), Outcome::Retry);
    }
}
