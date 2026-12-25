//! Windows-only bits: process times, local time, hardware names, end-session
//! listener. Other systems get harmless fallbacks.

use crate::report::Hardware;

#[cfg(windows)]
mod win {
    use super::*;
    use crate::sanitize;
    use std::path::PathBuf;
    use std::sync::OnceLock;
    use windows_sys::Win32::Foundation::*;
    use windows_sys::Win32::System::Registry::*;
    use windows_sys::Win32::System::SystemInformation::*;
    use windows_sys::Win32::System::Threading::*;
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn ft(f: FILETIME) -> u64 {
        ((f.dwHighDateTime as u64) << 32) | f.dwLowDateTime as u64
    }

    pub fn local_stamp() -> String {
        let mut t: SYSTEMTIME = unsafe { std::mem::zeroed() };
        unsafe { GetLocalTime(&mut t) };
        format!(
            "{:04}{:02}{:02}-{:02}{:02}{:02}",
            t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond
        )
    }

    fn created_of(h: HANDLE) -> Option<u64> {
        let mut c: FILETIME = unsafe { std::mem::zeroed() };
        let mut e = c;
        let mut k = c;
        let mut u = c;
        let ok = unsafe { GetProcessTimes(h, &mut c, &mut e, &mut k, &mut u) };
        (ok != 0).then(|| ft(c))
    }

    pub fn current_created() -> u64 {
        created_of(unsafe { GetCurrentProcess() }).unwrap_or(0)
    }

    /// Is the process `pid` that started at `created` still running?
    pub fn is_alive(pid: u32, created: u64) -> bool {
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if h.is_null() {
                // Markers live under this user's own folder, so their process
                // ran as this user and can always be opened for this query
                // (elevated copies included). "Access denied" means the number
                // now belongs to another user's or a protected process: ours
                // is gone.
                return false;
            }
            let mut code = 0u32;
            let running = GetExitCodeProcess(h, &mut code) != 0 && code == STILL_ACTIVE as u32;
            let same = created_of(h) == Some(created);
            CloseHandle(h);
            running && same
        }
    }

    /// Blocks until the process `pid` that started at `created` has ended
    /// (true). When it cannot be waited on but still runs, it is checked
    /// every 2 seconds instead, so "cannot watch" never counts as "ended".
    pub fn wait_for_exit(pid: u32, created: u64) -> bool {
        let waited = unsafe {
            let h = OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if h.is_null() {
                false
            } else {
                let ok = created_of(h) == Some(created) && WaitForSingleObject(h, INFINITE) == WAIT_OBJECT_0;
                CloseHandle(h);
                ok
            }
        };
        while !waited && still_running(pid, created) {
            std::thread::sleep(std::time::Duration::from_secs(2));
        }
        true
    }

    /// For the 2 second check: like is_alive, but an open that fails for
    /// another reason (no resources) is not taken as "ended". Gone: no such
    /// process, or the number now belongs to a process we may not open.
    fn still_running(pid: u32, created: u64) -> bool {
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if h.is_null() {
                let e = GetLastError();
                return e != ERROR_INVALID_PARAMETER && e != ERROR_ACCESS_DENIED;
            }
            // A query that fails is not taken as "ended" either.
            let mut code = 0u32;
            let running = GetExitCodeProcess(h, &mut code) == 0 || code == STILL_ACTIVE as u32;
            let same = created_of(h).map_or(true, |c| c == created);
            CloseHandle(h);
            running && same
        }
    }

    /// Image file name of a running process (for the mpv tool), lower case.
    pub fn image_name(pid: u32) -> Option<(String, u64)> {
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if h.is_null() {
                return None;
            }
            let mut buf = [0u16; 1024];
            let mut len = buf.len() as u32;
            let ok = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut len) != 0;
            let created = created_of(h);
            let mut code = 0u32;
            let running = GetExitCodeProcess(h, &mut code) != 0 && code == STILL_ACTIVE as u32;
            CloseHandle(h);
            if !ok || !running {
                return None;
            }
            let full = String::from_utf16_lossy(&buf[..len as usize]);
            let name = full.rsplit(['\\', '/']).next().unwrap_or("").to_ascii_lowercase();
            Some((name, created?))
        }
    }

    fn reg_string(root: HKEY, key: &str, value: &str) -> Option<String> {
        let k = wide(key);
        let v = wide(value);
        let mut buf = vec![0u16; 512];
        let mut size = (buf.len() * 2) as u32;
        let r = unsafe {
            RegGetValueW(
                root,
                k.as_ptr(),
                v.as_ptr(),
                RRF_RT_REG_SZ,
                std::ptr::null_mut(),
                buf.as_mut_ptr().cast(),
                &mut size,
            )
        };
        if r != ERROR_SUCCESS {
            return None;
        }
        let n = (size as usize / 2).saturating_sub(1).min(buf.len());
        Some(String::from_utf16_lossy(&buf[..n]).trim_end_matches('\0').to_string())
    }

    pub fn hardware() -> Hardware {
        let build = reg_string(
            HKEY_LOCAL_MACHINE,
            r"SOFTWARE\Microsoft\Windows NT\CurrentVersion",
            "CurrentBuildNumber",
        )
        .and_then(|s| s.trim().parse::<u32>().ok())
        .unwrap_or(0);
        let cpu = reg_string(
            HKEY_LOCAL_MACHINE,
            r"HARDWARE\DESCRIPTION\System\CentralProcessor\0",
            "ProcessorNameString",
        )
        .map(|s| sanitize::cpu(&s))
        .unwrap_or_else(|| sanitize::cpu(""));
        let mut gpus = Vec::new();
        for i in 0..16 {
            let key = format!(r"SYSTEM\CurrentControlSet\Control\Class\{{4d36e968-e325-11ce-bfc1-08002be10318}}\{i:04}");
            if let Some(d) = reg_string(HKEY_LOCAL_MACHINE, &key, "DriverDesc") {
                gpus.push(sanitize::gpu(&d));
            }
        }
        let other = crate::schema::schema().other.clone();
        let discrete = |g: &String| g.starts_with("NVIDIA") || g.starts_with("AMD Radeon RX") || g.starts_with("Intel Arc A") || g.starts_with("Intel Arc B");
        let gpu = gpus
            .iter()
            .find(|g| **g != other && discrete(g))
            .or_else(|| gpus.iter().find(|g| **g != other))
            .cloned()
            .unwrap_or(other);
        let mut m: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
        m.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
        let total = if unsafe { GlobalMemoryStatusEx(&mut m) } != 0 { m.ullTotalPhys } else { 0 };
        Hardware { os: sanitize::os(build), cpu, gpu, ram: sanitize::ram(total) }
    }

    static END_SESSION_FILES: OnceLock<Vec<PathBuf>> = OnceLock::new();
    pub const LISTENER_CLASS: &str = "AzuReportEndSessionListener";
    /// When this program was told that Windows is signing out or shutting
    /// down (unix seconds, 0 = not).
    static SESSION_ENDING_AT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

    /// Windows is signing out or shutting down. Some GUI libraries panic while
    /// their windows are torn down then (tao: a second WM_ENDSESSION after
    /// the loop is gone); the program is being ended anyway, so that is not a
    /// crash. Windows asks every program (WM_QUERYENDSESSION) before it tells
    /// any window that the session ends, so the flag is set in time.
    pub fn session_ending() -> bool {
        use std::sync::atomic::Ordering;
        if unsafe { GetSystemMetrics(SM_SHUTTINGDOWN) } != 0 {
            return true;
        }
        let t = SESSION_ENDING_AT.load(Ordering::Relaxed);
        t != 0 && crate::store::unix_now().saturating_sub(t) < 120
    }

    unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        use std::sync::atomic::Ordering;
        match msg {
            WM_QUERYENDSESSION => {
                SESSION_ENDING_AT.store(crate::store::unix_now(), Ordering::Relaxed);
                1
            }
            WM_ENDSESSION => {
                // wParam 0: another program cancelled the sign-out.
                SESSION_ENDING_AT.store(if wp != 0 { crate::store::unix_now() } else { 0 }, Ordering::Relaxed);
                if wp != 0 {
                    if let Some(files) = END_SESSION_FILES.get() {
                        for f in files {
                            let _ = std::fs::remove_file(f);
                        }
                    }
                }
                0
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }

    /// A hidden top-level window that receives WM_QUERYENDSESSION /
    /// WM_ENDSESSION whatever GUI toolkit the program uses. When Windows shuts
    /// down or the user signs out, the run marker is removed: that counts as a
    /// normal exit.
    pub fn start_end_session_listener(files: Vec<PathBuf>) {
        if END_SESSION_FILES.set(files).is_err() {
            return;
        }
        let _ = std::thread::Builder::new().name("azu-report-endsession".into()).spawn(|| unsafe {
            let class = wide(LISTENER_CLASS);
            let hinst = windows_sys::Win32::System::LibraryLoader::GetModuleHandleW(std::ptr::null());
            let wc = WNDCLASSW {
                style: 0,
                lpfnWndProc: Some(wndproc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: hinst,
                hIcon: std::ptr::null_mut(),
                hCursor: std::ptr::null_mut(),
                hbrBackground: std::ptr::null_mut(),
                lpszMenuName: std::ptr::null(),
                lpszClassName: class.as_ptr(),
            };
            RegisterClassW(&wc);
            let title = wide("azu-report");
            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW,
                class.as_ptr(),
                title.as_ptr(),
                WS_POPUP,
                0,
                0,
                0,
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                hinst,
                std::ptr::null(),
            );
            if hwnd.is_null() {
                return;
            }
            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        });
    }

    /// Finds the listener window of this process (tests only).
    pub fn listener_window() -> Option<HWND> {
        let class = wide(LISTENER_CLASS);
        let pid = std::process::id();
        let mut after: HWND = std::ptr::null_mut();
        loop {
            let h = unsafe { FindWindowExW(std::ptr::null_mut(), after, class.as_ptr(), std::ptr::null()) };
            if h.is_null() {
                return None;
            }
            let mut owner = 0u32;
            unsafe { GetWindowThreadProcessId(h, &mut owner) };
            if owner == pid {
                return Some(h);
            }
            after = h;
        }
    }

    /// # Safety
    /// `h` must be a window handle from `listener_window`.
    pub unsafe fn send_end_session(h: HWND) -> isize {
        unsafe {
            let q = SendMessageW(h, WM_QUERYENDSESSION, 0, ENDSESSION_LOGOFF as isize);
            SendMessageW(h, WM_ENDSESSION, 1, ENDSESSION_LOGOFF as isize);
            q
        }
    }

    pub fn open_folder(dir: &std::path::Path) -> bool {
        use windows_sys::Win32::UI::Shell::ShellExecuteW;
        let _ = std::fs::create_dir_all(dir);
        let op = wide("open");
        let path: Vec<u16> = dir.as_os_str().encode_wide_z();
        let r = unsafe {
            ShellExecuteW(std::ptr::null_mut(), op.as_ptr(), path.as_ptr(), std::ptr::null(), std::ptr::null(), SW_SHOWNORMAL)
        };
        r as isize > 32
    }

    pub fn open_url(url: &str) -> bool {
        use windows_sys::Win32::UI::Shell::ShellExecuteW;
        if !url.starts_with("https://github.com/") {
            return false;
        }
        let op = wide("open");
        let u = wide(url);
        let r = unsafe {
            ShellExecuteW(std::ptr::null_mut(), op.as_ptr(), u.as_ptr(), std::ptr::null(), std::ptr::null(), SW_SHOWNORMAL)
        };
        r as isize > 32
    }

    trait WideZ {
        fn encode_wide_z(&self) -> Vec<u16>;
    }
    impl WideZ for std::ffi::OsStr {
        fn encode_wide_z(&self) -> Vec<u16> {
            use std::os::windows::ffi::OsStrExt;
            self.encode_wide().chain(std::iter::once(0)).collect()
        }
    }
}

#[cfg(windows)]
pub use win::*;

#[cfg(not(windows))]
mod other {
    use super::*;
    pub fn local_stamp() -> String {
        crate::store::stamp(crate::store::unix_now())
    }
    pub fn current_created() -> u64 {
        0
    }
    pub fn is_alive(_pid: u32, _created: u64) -> bool {
        true
    }
    pub fn image_name(_pid: u32) -> Option<(String, u64)> {
        None
    }
    pub fn wait_for_exit(_pid: u32, _created: u64) -> bool {
        false
    }
    pub fn hardware() -> Hardware {
        Hardware::unknown()
    }
    pub fn start_end_session_listener(_files: Vec<std::path::PathBuf>) {}
    pub fn session_ending() -> bool {
        false
    }
    pub fn open_folder(_dir: &std::path::Path) -> bool {
        false
    }
    pub fn open_url(_url: &str) -> bool {
        false
    }
}

#[cfg(not(windows))]
pub use other::*;
