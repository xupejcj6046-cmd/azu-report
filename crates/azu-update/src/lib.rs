//! azu-update：阿梓系列的一鍵更新。
//!
//! ```ignore
//! fn main() {
//!     // 第一行：更新小幫手模式就做完換檔後結束（不要先開視窗、不要先開錯誤回報）
//!     if azu_update::run_helper_if_asked() { return; }
//!     let up = azu_update::Config::new("AzuMeowClean", "12.0.2-azu.2", "owner/AzuMeowClean", azu_update::Kind::Portable);
//!     match azu_update::startup(&up) { ... }   // 斷電復原、換回舊版的通知
//!     // ……主視窗出來以後……
//!     azu_update::confirm_started(&up);         // 新版開成功，舊版才刪
//!     // 使用者按「檢查更新」（放在背景執行緒）：
//!     if let Ok(Some(update)) = azu_update::check(&up) {
//!         // 顯示 update.notes，使用者按「下載並更新」才往下
//!         let ready = azu_update::download(&up, &update, &cancel, &mut |done, total| ...)?;
//!         ready.install_and_restart()?;          // 成功就馬上結束程式
//!     }
//! }
//! ```
//!
//! - 更新清單（`azu-update.json`）用 Ed25519 簽名，程式只認內建的公鑰；
//!   程式名、架構、種類不對，或版本沒有比較新，就不裝。
//! - 每個檔案驗大小和 SHA-256；檔名不能跑出程式資料夾。
//! - 換檔前先備份；新版回報「開好了」才刪備份；新版開不起來、換到一半斷電、
//!   檔案被鎖住，都會換回舊版。
//! - 資料夾不能寫（唯讀隨身碟、沒權限）或程式改過檔名，就回 `NeedsManual`，由程式開下載頁；
//!   絕不要求系統管理員權限。

pub mod http;
pub mod manifest;
pub mod sign;
pub mod swap;
pub mod sys;
pub mod version;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

pub use manifest::Kind;
use manifest::{Expect, Manifest, Problem};
use swap::{Found, Journal, Layout, State};

const HELPER_ARG: &str = "--azu-update-helper";
/// The previous version, put back at start, waits for this process to end before it
/// opens: a program that allows one copy would otherwise hand itself to the ending one.
const RESTART_ARG: &str = "--azu-update-restart";
/// How long the helper waits for the program to close.
const CLOSE_WAIT_MS: u32 = 120_000;
/// How long the new version has to say it started.
const START_WAIT: Duration = Duration::from_secs(90);
/// Kept free on the disk beyond what the update needs.
const SPARE_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct Config {
    pub app: String,
    pub version: String,
    pub repo: String,
    pub kind: Kind,
    exe: PathBuf,
    base: PathBuf,
    state_dir: PathBuf,
    server: String,
    extra_keys: Vec<(String, [u8; 32])>,
}

impl Config {
    /// `app`: English name in the update list; `repo`: `owner/name` on GitHub.
    pub fn new(app: &str, version: &str, repo: &str, kind: Kind) -> Self {
        let exe = std::env::current_exe().unwrap_or_default();
        let base = exe.parent().map(Path::to_path_buf).unwrap_or_default();
        let state_dir = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir).join(app).join("azu-update");
        Config {
            app: app.into(),
            version: version.into(),
            repo: repo.into(),
            kind,
            exe,
            base,
            state_dir,
            server: "https://github.com/".into(),
            extra_keys: Vec::new(),
        }
    }

    /// Tests only: a server on this computer instead of GitHub.
    #[cfg(feature = "test-keys")]
    pub fn with_test_server(mut self, url: &str) -> Self {
        let mut s = url.to_string();
        if !s.ends_with('/') {
            s.push('/');
        }
        self.server = s;
        self
    }

    /// Tests only: trust one more public key (64 hex digits).
    #[cfg(feature = "test-keys")]
    pub fn with_test_key(mut self, id: &str, public_hex: &str) -> Self {
        if let Some(k) = sign::unhex::<32>(public_hex) {
            self.extra_keys.push((id.into(), k));
        }
        self
    }

    fn release_prefix(&self) -> String {
        format!("{}{}/releases/", self.server, self.repo)
    }

    /// The release page list, for "download it yourself".
    pub fn releases_page(&self) -> String {
        format!("{}{}/releases/latest", self.server, self.repo)
    }

    fn layout(&self) -> Layout {
        match self.kind {
            Kind::Portable => Layout::new(&self.base),
            Kind::Installer => Layout::new(&self.state_dir),
        }
    }

    fn exe_name(&self) -> String {
        self.exe.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Update {
    pub version: String,
    /// Plain text from the signed list: show it before downloading.
    pub notes: String,
    /// Release page of this version.
    pub page: String,
    manifest: Manifest,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Network,
    /// The list or its signature does not check out: never install.
    Signature,
    Manifest(Problem),
    /// Another update is running.
    Busy,
    /// This folder cannot be written: open `page` so the user can download it.
    NeedsManual { page: String },
    DiskSpace { need: u64, free: u64 },
    /// A downloaded file is not what the list says.
    BadFile(String),
    Cancelled,
    Io(String),
}

fn arch() -> &'static str {
    std::env::consts::ARCH
}

/// Downloads and checks the signed update list. `Ok(None)`: nothing newer.
pub fn check(cfg: &Config) -> Result<Option<Update>, Error> {
    let prefix = cfg.release_prefix();
    let body = http::get_bytes(&format!("{prefix}latest/download/{}", manifest::MANIFEST_NAME), manifest::MAX_MANIFEST_BYTES)
        .map_err(|_| Error::Network)?;
    let sig = http::get_bytes(&format!("{prefix}latest/download/{}", manifest::SIGNATURE_NAME), 4096).map_err(|_| Error::Network)?;
    let sig = String::from_utf8(sig).map_err(|_| Error::Signature)?;
    if !sign::verify(&body, &sig, &sign::trusted_keys(&cfg.extra_keys)) {
        return Err(Error::Signature);
    }
    let m = manifest::parse(&body).ok_or(Error::Manifest(Problem::Format))?;
    let expect = Expect { app: &cfg.app, arch: arch(), kind: cfg.kind, current_version: &cfg.version, release_prefix: &prefix };
    match manifest::check(&m, &expect) {
        Ok(()) => Ok(Some(Update { version: m.version.clone(), notes: m.notes.clone(), page: m.page.clone(), manifest: m })),
        Err(Problem::NotNewer) => Ok(None),
        Err(p) => Err(Error::Manifest(p)),
    }
}

/// Downloaded, checked and ready to put in place.
pub struct Ready {
    cfg: Config,
    layout: Layout,
    journal: Journal,
    _lock: fs::File,
}

fn io(e: std::io::Error) -> Error {
    Error::Io(e.kind().to_string())
}

/// A folder between the program folder and `name` that is a link (symlink or
/// junction) to somewhere else: files would land outside the program folder.
fn leaves_through_a_link(base: &Path, name: &str) -> bool {
    let mut p = base.to_path_buf();
    for part in name.split('/') {
        p.push(part);
        match fs::symlink_metadata(&p) {
            Ok(md) if md.file_type().is_symlink() => return true,
            Ok(_) => {}
            Err(_) => return false,
        }
    }
    false
}

fn can_write_here(l: &Layout, m: &Manifest) -> bool {
    let work = l.work.strip_prefix(&l.base).ok().and_then(|w| w.to_str()).unwrap_or(manifest::WORK_DIR);
    if leaves_through_a_link(&l.base, work) || m.files.iter().any(|f| leaves_through_a_link(&l.base, &f.name)) {
        return false;
    }
    if fs::create_dir_all(&l.work).is_err() {
        return false;
    }
    let probe = l.work.join("probe.tmp");
    if fs::write(&probe, b"x").is_err() || fs::remove_file(&probe).is_err() {
        return false;
    }
    m.files.iter().all(|f| fs::metadata(l.target(&f.name)).map_or(true, |md| !md.permissions().readonly()))
}

fn take_lock(l: &Layout) -> Result<fs::File, Error> {
    swap::open_lock(l).map_err(|_| Error::Busy)
}

/// Downloads every file into the work folder and checks size and SHA-256.
/// `progress(done, total)` in bytes. Nothing next to the program changes.
pub fn download(cfg: &Config, update: &Update, cancel: &AtomicBool, progress: &mut dyn FnMut(u64, u64)) -> Result<Ready, Error> {
    let l = cfg.layout();
    let m = &update.manifest;
    // The update must still fit this program as it is now (an `Update` kept from
    // earlier, or from another program's `Config`, is checked again).
    let prefix = cfg.release_prefix();
    let expect = Expect { app: &cfg.app, arch: arch(), kind: cfg.kind, current_version: &cfg.version, release_prefix: &prefix };
    manifest::check(m, &expect).map_err(Error::Manifest)?;
    match swap::load_journal(&l) {
        Ok(None) => {}
        Ok(Some(j)) if j.state == State::Staged => {}
        _ => return Err(Error::Busy),
    }
    // The program was renamed (or the list does not carry it): the new version would
    // land next to it under another name, so let the user download it instead.
    let exe_listed = m.files.iter().any(|f| f.name.eq_ignore_ascii_case(&cfg.exe_name()));
    if cfg.kind == Kind::Portable && (!exe_listed || !can_write_here(&l, m)) {
        return Err(Error::NeedsManual { page: update.page.clone() });
    }
    fs::create_dir_all(&l.work).map_err(|_| Error::NeedsManual { page: update.page.clone() })?;
    let lock = take_lock(&l)?;
    let _ = fs::remove_dir_all(l.work.join("staged"));
    let total: u64 = m.files.iter().map(|f| f.size).sum();
    let existing: u64 = m.files.iter().filter_map(|f| fs::metadata(l.target(&f.name)).ok()).map(|md| md.len()).sum();
    // Download + backup of what it replaces + the helper copy of the program.
    let helper = fs::metadata(&cfg.exe).map(|md| md.len()).unwrap_or(0);
    let need = total + existing + helper + SPARE_BYTES;
    let free = sys::free_space(&l.work).ok_or_else(|| Error::Io("free space".into()))?;
    if free < need {
        return Err(Error::DiskSpace { need, free });
    }
    let mut done_before = 0u64;
    for f in &m.files {
        let path = l.staged(&f.name);
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir).map_err(io)?;
        }
        let mut file = fs::File::create(&path).map_err(io)?;
        let got = http::get_to_file(&f.url, f.size, &mut file, cancel, &mut |n| progress(done_before + n, total));
        drop(file);
        let ok = match got {
            Ok((size, hash)) => size == f.size && hash == f.sha256,
            Err(http::Fail::Cancelled) => {
                let _ = fs::remove_dir_all(l.work.join("staged"));
                return Err(Error::Cancelled);
            }
            Err(http::Fail::Write) => return Err(Error::Io("write".into())),
            Err(_) => {
                let _ = fs::remove_dir_all(l.work.join("staged"));
                return Err(Error::Network);
            }
        };
        if !ok {
            let _ = fs::remove_dir_all(l.work.join("staged"));
            return Err(Error::BadFile(f.name.clone()));
        }
        done_before += f.size;
    }
    let journal = Journal {
        app: cfg.app.clone(),
        from: cfg.version.clone(),
        to: m.version.clone(),
        state: State::Staged,
        files: m.files.iter().map(|f| f.name.clone()).collect(),
        sha256: m.files.iter().map(|f| f.sha256.clone()).collect(),
        existed: Vec::new(),
        launches: 0,
        helper_pid: 0,
        helper_started: 0,
        reason: String::new(),
    };
    swap::write_journal(&l, &journal).map_err(io)?;
    Ok(Ready { cfg: cfg.clone(), layout: l, journal, _lock: lock })
}

impl Ready {
    pub fn version(&self) -> &str {
        &self.journal.to
    }

    /// Portable: backs up, starts the helper that swaps the files once this program
    /// has closed, and returns: **quit right away** after `Ok`. Installer: starts the
    /// downloaded installer; quit as well.
    pub fn install_and_restart(mut self) -> Result<(), Error> {
        let l = &self.layout;
        match self.cfg.kind {
            Kind::Installer => {
                swap::verify_staged(l, &self.journal).map_err(Error::BadFile)?;
                let setup = l.staged(&self.journal.files[0]);
                sys::spawn_detached(&setup, &[], &l.work).map_err(io)?;
                Ok(())
            }
            Kind::Portable => {
                let helper = l.helper_dir().join(self.cfg.exe_name());
                fs::create_dir_all(l.helper_dir()).map_err(io)?;
                fs::copy(&self.cfg.exe, &helper).map_err(io)?;
                swap::back_up(l, &mut self.journal).map_err(io)?;
                let pid = std::process::id().to_string();
                let base = l.base.to_string_lossy().into_owned();
                let name = self.cfg.exe_name();
                let child = match sys::spawn_detached(&helper, &[HELPER_ARG, &pid, &base, &name], &l.work) {
                    Ok(child) => child,
                    Err(e) => {
                        // Nothing next to the program changed: back to "downloaded", so
                        // that downloading again works without restarting the program.
                        let _ = swap::undo_back_up(l, &mut self.journal);
                        return Err(io(e));
                    }
                };
                self.journal.helper_pid = child.id();
                self.journal.helper_started = sys::process_start_time(child.id()).unwrap_or(0);
                swap::write_journal(l, &self.journal).map_err(io)?;
                Ok(())
            }
        }
    }
}

/// What the start found; show `RolledBack` to the user once.
#[derive(Debug, PartialEq, Eq)]
pub enum Notice {
    None,
    /// This version is new: call `confirm_started` once the window is up.
    Trial,
    /// An update is being put in place right now.
    Busy,
    /// The update to `version` did not work and the previous version is back.
    RolledBack { version: String, reason: String },
}

/// Call first thing in `main` (after `run_helper_if_asked`). Finishes or undoes an
/// interrupted update. If the running program itself had to be put back, it starts
/// the previous version (which waits for this process to end) and quits this
/// process: call it before error reports are set up, so that quitting here is not
/// taken for a crash.
pub fn startup(cfg: &Config) -> Notice {
    match swap::on_start(&cfg.layout(), &cfg.version, Some(&cfg.exe), sys::same_process_alive) {
        Found::Nothing => Notice::None,
        Found::Trial => Notice::Trial,
        Found::Busy => Notice::Busy,
        Found::RolledBack { to, reason } => Notice::RolledBack { version: to, reason },
        Found::Restart { to, reason } => {
            let pid = std::process::id().to_string();
            if sys::spawn_detached(&cfg.exe, &[RESTART_ARG, &pid], &cfg.base).is_ok() {
                std::process::exit(0);
            }
            // Could not start the old version again: carry on in this process.
            Notice::RolledBack { version: to, reason }
        }
    }
}

/// The new version is up and running: the helper stops watching and the backup
/// is removed a few seconds later.
pub fn confirm_started(cfg: &Config) {
    let l = cfg.layout();
    if swap::confirm(&l, &cfg.version) {
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(3));
            if swap::read_journal(&l).is_some_and(|j| j.state == State::Confirmed) {
                swap::clean_up(&l);
            }
        });
    }
}

/// Opens the release page (when `NeedsManual`).
pub fn open_page(url: &str) -> bool {
    sys::open_page(url)
}

/// The helper: started by `install_and_restart` from a copy of the old program.
/// Returns true when this process was the helper (then quit at once).
pub fn run_helper_if_asked() -> bool {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some(RESTART_ARG) {
        // Wait until the copy that put this version back has ended, then open it
        // again without the extra arguments.
        if let (3, Ok(pid)) = (args.len(), args.get(2).map_or(Err(()), |p| p.parse::<u32>().map_err(drop))) {
            if sys::wait_for_exit(pid, CLOSE_WAIT_MS) {
                if let Ok(exe) = std::env::current_exe() {
                    let dir = exe.parent().map(Path::to_path_buf).unwrap_or_default();
                    let _ = sys::spawn_detached(&exe, &[], &dir);
                }
            }
        }
        return true;
    }
    if args.get(1).map(String::as_str) != Some(HELPER_ARG) || args.len() != 5 {
        return false;
    }
    let (Ok(pid), base, name) = (args[2].parse::<u32>(), PathBuf::from(&args[3]), args[4].clone()) else { return true };
    if !manifest::safe_name(&name) || name.contains('/') {
        return true;
    }
    helper(pid, &base, &name);
    true
}

fn helper(pid: u32, base: &Path, exe_name: &str) {
    let l = Layout::new(base);
    if !swap::read_journal(&l).is_some_and(|j| j.state == State::BackedUp) {
        return;
    }
    let exe = l.target(exe_name);
    let closed = sys::wait_for_exit(pid, CLOSE_WAIT_MS);
    // Read it again only now: the program wrote this helper's PID after starting it.
    let Some(mut j) = swap::read_journal(&l) else { return };
    if j.state != State::BackedUp {
        return;
    }
    if !closed {
        // The program did not close: change nothing; the next start cleans up.
        j.helper_pid = 0;
        j.reason = "still running".into();
        let _ = swap::write_journal(&l, &j);
        return;
    }
    // From here on the journal names this process as the helper.
    j.helper_pid = std::process::id();
    j.helper_started = sys::process_start_time(j.helper_pid).unwrap_or(0);
    // The downloaded files waited on disk: check them once more against the list.
    let swapped = swap::verify_staged(&l, &j)
        .map_err(|name| format!("changed:{name}"))
        .and_then(|()| swap::swap_in(&l, &mut j).map_err(|name| format!("locked:{name}")));
    if let Err(reason) = swapped {
        // Start the old version only once it is really back; otherwise the next
        // start finishes the roll back.
        if swap::roll_back(&l, &mut j, None, &reason).is_ok() {
            let _ = sys::spawn_detached(&exe, &[], base);
        }
        return;
    }
    let Ok(mut child) = sys::spawn_detached(&exe, &[], base) else {
        let _ = swap::roll_back(&l, &mut j, None, "start");
        return;
    };
    let deadline = Instant::now() + START_WAIT;
    let confirmed = |l: &Layout| swap::read_journal(l).is_some_and(|j| j.state == State::Confirmed);
    loop {
        std::thread::sleep(Duration::from_millis(300));
        if confirmed(&l) {
            return;
        }
        if matches!(child.try_wait(), Ok(Some(_))) || Instant::now() > deadline {
            break;
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    if confirmed(&l) {
        return;
    }
    // The new version did not start: put the old one back and start it.
    let Some(mut j) = swap::read_journal(&l) else { return };
    if swap::roll_back(&l, &mut j, None, "start").is_ok() {
        let _ = sys::spawn_detached(&exe, &[], base);
    }
}

#[cfg(all(test, windows))]
mod link_tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn a_junction_inside_the_program_folder_is_not_followed() {
        let dir = tempfile::tempdir().unwrap();
        let (base, elsewhere) = (dir.path().join("app"), dir.path().join("elsewhere"));
        fs::create_dir_all(&base).unwrap();
        fs::create_dir_all(&elsewhere).unwrap();
        let made = Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .arg(base.join("data"))
            .arg(&elsewhere)
            .output()
            .unwrap();
        assert!(made.status.success());
        assert!(leaves_through_a_link(&base, "data/config.json"));
        assert!(!leaves_through_a_link(&base, "other/config.json"));
        assert!(!leaves_through_a_link(&base, "app.exe"));
    }
}
