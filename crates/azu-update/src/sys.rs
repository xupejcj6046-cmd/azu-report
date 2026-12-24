//! Windows bits: processes, free space, opening a page.

use std::path::Path;
use std::process::{Child, Command};

#[cfg(windows)]
use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ACCESS_DENIED, STILL_ACTIVE, WAIT_OBJECT_0};
#[cfg(windows)]
use windows_sys::Win32::System::Threading::{
    GetExitCodeProcess, GetProcessTimes, OpenProcess, WaitForSingleObject, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_SYNCHRONIZE,
};

#[cfg(windows)]
pub fn process_alive(pid: u32) -> bool {
    // SAFETY: the handle is checked and closed here.
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            // There but not ours to look at: it is running.
            return GetLastError() == ERROR_ACCESS_DENIED;
        }
        let mut code = 0u32;
        let ok = GetExitCodeProcess(h, &mut code) != 0;
        CloseHandle(h);
        ok && code == STILL_ACTIVE as u32
    }
}

/// When the process started (FILETIME as one number), or None if it is gone.
#[cfg(windows)]
pub fn process_start_time(pid: u32) -> Option<u64> {
    use windows_sys::Win32::Foundation::FILETIME;
    // SAFETY: the handle is checked and closed here; the FILETIMEs outlive the call.
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return None;
        }
        let zero = || FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
        let (mut c, mut e, mut k, mut u) = (zero(), zero(), zero(), zero());
        let ok = GetProcessTimes(h, &mut c, &mut e, &mut k, &mut u) != 0;
        CloseHandle(h);
        ok.then(|| (u64::from(c.dwHighDateTime) << 32) | u64::from(c.dwLowDateTime))
    }
}

/// The process `pid` is running and is the one that started at `started`
/// (0 = start time unknown: only check that it runs).
pub fn same_process_alive(pid: u32, started: u64) -> bool {
    // A start time that cannot be read (not ours to look at) counts as the same one.
    process_alive(pid) && (started == 0 || process_start_time(pid).map_or(true, |t| t == started))
}

/// Waits until the process has ended; false on timeout.
#[cfg(windows)]
pub fn wait_for_exit(pid: u32, timeout_ms: u32) -> bool {
    // SAFETY: the handle is checked and closed here.
    unsafe {
        let h = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        if h.is_null() {
            // Already gone.
            return true;
        }
        let r = WaitForSingleObject(h, timeout_ms);
        CloseHandle(h);
        r == WAIT_OBJECT_0
    }
}

#[cfg(windows)]
pub fn free_space(dir: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let w: Vec<u16> = dir.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    let mut free = 0u64;
    // SAFETY: `w` is NUL-terminated and outlives the call.
    let ok = unsafe { GetDiskFreeSpaceExW(w.as_ptr(), &mut free, std::ptr::null_mut(), std::ptr::null_mut()) };
    (ok != 0).then_some(free)
}

/// Starts a program that keeps running after this one quits.
pub fn spawn_detached(exe: &Path, args: &[&str], dir: &Path) -> std::io::Result<Child> {
    let mut cmd = Command::new(exe);
    cmd.args(args).current_dir(dir);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        cmd.creation_flags(CREATE_BREAKAWAY_FROM_JOB | CREATE_NEW_PROCESS_GROUP);
        if let Ok(child) = cmd.spawn() {
            return Ok(child);
        }
        // The job does not allow breaking away: start it inside it.
        cmd.creation_flags(CREATE_NEW_PROCESS_GROUP);
    }
    cmd.spawn()
}

/// Opens a web page in the default browser (only https pages of the release).
#[cfg(windows)]
pub fn open_page(url: &str) -> bool {
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    if !url.starts_with("https://") || url.chars().any(|c| c.is_whitespace() || c == '"') {
        return false;
    }
    let w = |s: &str| s.encode_utf16().chain(std::iter::once(0)).collect::<Vec<u16>>();
    let (verb, file) = (w("open"), w(url));
    // SAFETY: NUL-terminated buffers that outlive the call.
    let r = unsafe { ShellExecuteW(std::ptr::null_mut(), verb.as_ptr(), file.as_ptr(), std::ptr::null(), std::ptr::null(), SW_SHOWNORMAL) };
    r as usize > 32
}

#[cfg(not(windows))]
pub fn process_alive(_pid: u32) -> bool {
    false
}
#[cfg(not(windows))]
pub fn process_start_time(_pid: u32) -> Option<u64> {
    None
}
#[cfg(not(windows))]
pub fn wait_for_exit(_pid: u32, _timeout_ms: u32) -> bool {
    true
}
#[cfg(not(windows))]
pub fn free_space(_dir: &Path) -> Option<u64> {
    None
}
#[cfg(not(windows))]
pub fn open_page(_url: &str) -> bool {
    false
}
