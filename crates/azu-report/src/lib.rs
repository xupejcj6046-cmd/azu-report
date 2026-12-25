//! 阿梓系列的錯誤回報（azu-report）。
//!
//! ```no_run
//! let rep = azu_report::init(azu_report::Config::new("AzuMeowClean", "阿梓喵清", "12.0.2-azu.1", "xupejcj6046-cmd/AzuMeowClean"));
//! rep.startup_check();          // next-start question / upload, on its own thread
//! // ... run the program ...
//! rep.finish();                 // normal exit
//! ```
//!
//! * Local files only in the panic hook; upload on the next start.
//! * Only fixed-format fields are sent (see `schema/report-v1.json`).
//! * Consent lives in `%LOCALAPPDATA%\<App>\azu-report\consent.json`: it does
//!   not travel with the program folder or exported settings.

pub mod dialog;
mod hook;
#[cfg(feature = "logger")]
pub mod logger;
pub mod marker;
pub mod platform;
pub mod report;
pub mod sanitize;
pub mod schema;
pub mod store;
pub mod upload;

pub use dialog::{Decision, PRIVACY};
pub use hook::catch_expected;
pub use report::{Hardware, Report};
pub use store::Mode;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

/// The Worker on the 工具箱 account's workers.dev address (deployed 12/24).
pub const ENDPOINT: &str = "https://azu-report.subtitle-site.workers.dev/v1/report";
/// Where reports go when the test override is set but is not this computer:
/// nowhere (they stay queued), so a mistyped test setup never reaches the
/// real server.
pub const NOWHERE: &str = "https://azu-report.invalid/v1/report";

/// Test override; only honoured when it points at this computer.
pub const ENDPOINT_ENV: &str = "AZU_REPORT_ENDPOINT";
/// Hidden switch to make the program fail on purpose (testing).
pub const SELFTEST_ENV: &str = "AZU_REPORT_SELFTEST";

#[derive(Debug, Clone)]
pub struct Config {
    /// One of the five names in the schema, e.g. "AzuMeowClean".
    pub app: String,
    /// Shown in the preview window, e.g. "阿梓喵清".
    pub display_name: String,
    pub version: String,
    /// GitHub "owner/repo" for "回報問題".
    pub issue_repo: String,
    /// Defaults to `store::default_log_dir`.
    pub log_dir: Option<PathBuf>,
    /// Defaults to `%LOCALAPPDATA%\<app>\azu-report` (tests override it).
    pub base_dir: Option<PathBuf>,
    /// Seconds to wait before showing the question, so the main window is up first.
    pub ask_delay: Duration,
    /// Returns true while a panic is expected and caught on this thread (for
    /// libraries that mark their own `catch_unwind` without depending on this
    /// crate). See also [`catch_expected`].
    pub ignore_panic: Option<fn() -> bool>,
    /// Decoder crates that hand work to other threads (rawler decodes with
    /// rayon). While a [`catch_expected`] call (or `ignore_anywhere`) is active
    /// on any thread, a panic whose location is inside one of these crates is
    /// the corrupt-file case on a helper thread, not a crash. Crate names as
    /// in Cargo.toml, e.g. `&["rawler"]`.
    pub expected_crates: &'static [&'static str],
    /// Like `ignore_panic`, but true while an expected panic is being caught
    /// on any thread (used together with `expected_crates`).
    pub ignore_anywhere: Option<fn() -> bool>,
}

impl Config {
    pub fn new(app: &str, display_name: &str, version: &str, issue_repo: &str) -> Config {
        Config {
            app: app.into(),
            display_name: display_name.into(),
            version: version.into(),
            issue_repo: issue_repo.into(),
            log_dir: None,
            base_dir: None,
            ask_delay: Duration::from_millis(1500),
            ignore_panic: None,
            expected_crates: &[],
            ignore_anywhere: None,
        }
    }
}

pub struct Reporter {
    pub cfg: Config,
    pub paths: store::Paths,
    pub marker: marker::Marker,
    endpoint: String,
    enabled: bool,
}

static GLOBAL: OnceLock<Reporter> = OnceLock::new();

/// Errors recorded per process, at most.
pub const MAX_ERRORS_PER_RUN: usize = 20;
static SEEN_ERRORS: std::sync::Mutex<Vec<(String, String)>> = std::sync::Mutex::new(Vec::new());

/// An error repeated every frame writes one record: the same code and place
/// once per run, and no more than `MAX_ERRORS_PER_RUN` in all.
/// Returns the record's number in this run (part of its file name, so two
/// errors in the same second never share a file), or None to skip it.
fn first_error(code: &str, raw_location: &str) -> Option<usize> {
    let Ok(mut seen) = SEEN_ERRORS.lock() else { return None };
    if seen.len() >= MAX_ERRORS_PER_RUN || seen.iter().any(|(c, l)| c == code && l == raw_location) {
        return None;
    }
    seen.push((code.to_string(), raw_location.to_string()));
    Some(seen.len())
}

/// The reporter set up by `init`, if any.
pub fn global() -> Option<&'static Reporter> {
    GLOBAL.get()
}

/// Call first thing in `main`: creates the run marker, installs the panic hook
/// and the end-session listener. A second call returns the first reporter.
pub fn init(cfg: Config) -> &'static Reporter {
    if let Some(r) = GLOBAL.get() {
        return r;
    }
    let base = cfg.base_dir.clone().or_else(|| store::default_base(&cfg.app));
    let enabled = base.is_some() && schema::schema().valid_app(&cfg.app) && schema::schema().valid_version(&cfg.version);
    let base = base.unwrap_or_else(|| std::env::temp_dir().join(&cfg.app).join("azu-report"));
    let log_dir = cfg.log_dir.clone().unwrap_or_else(|| store::default_log_dir(&cfg.app));
    let paths = store::Paths { base, log_dir };
    paths.ensure();
    let marker = marker::create(&paths.run(), &cfg.version);
    let endpoint = endpoint_for(std::env::var(ENDPOINT_ENV).ok());
    let rep = Reporter { cfg, paths, marker, endpoint, enabled };
    let rep = GLOBAL.get_or_init(|| rep);
    hook::install(hook::HookCtx {
        app: rep.cfg.app.clone(),
        display_name: rep.cfg.display_name.clone(),
        version: rep.cfg.version.clone(),
        pending_dir: rep.paths.pending(),
        log_dir: rep.paths.log_dir.clone(),
        panicked_flag: rep.marker.panicked.clone(),
        ignore: rep.cfg.ignore_panic,
        expected_crates: rep.cfg.expected_crates,
        ignore_anywhere: rep.cfg.ignore_anywhere,
    });
    platform::start_end_session_listener(rep.marker.files());
    rep.selftest_now();
    rep
}

/// The server to use: the real one, or with the test override set, this
/// computer only.
pub fn endpoint_for(override_value: Option<String>) -> String {
    match override_value {
        None => ENDPOINT.to_string(),
        Some(e) if upload::is_loopback(&e) => e,
        Some(_) => NOWHERE.to_string(),
    }
}

/// For the mpv helper (`azu-report.exe`): a reporter that watches another
/// process (`target_pid`, started at `target_created`) instead of itself.
/// No panic hook for the target; the marker is the target's.
pub fn helper(cfg: Config, target_pid: u32, target_created: u64) -> Reporter {
    let base = cfg.base_dir.clone().or_else(|| store::default_base(&cfg.app));
    let enabled = base.is_some() && schema::schema().valid_app(&cfg.app) && schema::schema().valid_version(&cfg.version);
    let base = base.unwrap_or_else(|| std::env::temp_dir().join(&cfg.app).join("azu-report"));
    let log_dir = cfg.log_dir.clone().unwrap_or_else(|| store::default_log_dir(&cfg.app));
    let paths = store::Paths { base, log_dir };
    paths.ensure();
    let marker = marker::Marker::for_run(&paths.run(), target_pid, target_created);
    let endpoint = endpoint_for(std::env::var(ENDPOINT_ENV).ok());
    Reporter { cfg, paths, marker, endpoint, enabled }
}

/// For the helper: the question is only open while the watched program runs.
/// When the program ends first, `leave` runs (the helper exits) without an
/// answer, so the reports saved for the question are asked again on the next
/// start, as when a program closes with its preview window open. Without this
/// an unanswered window kept the helper running after mpv had closed, and the
/// uninstaller could not delete it.
pub struct TargetWatch {
    state: Arc<WatchState>,
    #[cfg(test)]
    thread: Option<std::thread::JoinHandle<()>>,
}

/// `WatchState::state`: nothing asked yet / question open / answered / program ended.
const IDLE: u8 = 0;
const ASKING: u8 = 1;
const ANSWERED: u8 = 2;
const GONE: u8 = 3;

struct WatchState {
    state: AtomicU8,
    leave: Box<dyn Fn() + Send + Sync>,
    /// Set once the watch's `leave` returned (only in tests: the helper's exits).
    left: (std::sync::Mutex<bool>, std::sync::Condvar),
}

impl TargetWatch {
    /// `wait` blocks until the program has ended (true) or returns false when
    /// it cannot be watched; then the question works as before.
    pub fn start(wait: impl FnOnce() -> bool + Send + 'static, leave: impl Fn() + Send + Sync + 'static) -> Self {
        let state = Arc::new(WatchState {
            state: AtomicU8::new(IDLE),
            leave: Box::new(leave),
            left: (std::sync::Mutex::new(false), std::sync::Condvar::new()),
        });
        let s = Arc::clone(&state);
        // One state for both threads: an answer (ASKING -> ANSWERED) and the
        // program ending (ASKING -> GONE) cannot both win, so an answer the
        // main thread accepted is never cut off by `leave`.
        let thread = std::thread::Builder::new()
            .name("azu-report-watch".into())
            .spawn(move || {
                if wait() && s.state.swap(GONE, Ordering::SeqCst) == ASKING {
                    (s.leave)();
                    let (lock, cv) = &s.left;
                    *lock.lock().unwrap_or_else(|e| e.into_inner()) = true;
                    cv.notify_all();
                }
            })
            .ok();
        #[cfg(not(test))]
        drop(thread);
        Self {
            state,
            #[cfg(test)]
            thread,
        }
    }

    /// Runs `ask` unless the program has already ended. None means `leave`
    /// ran (it does not return in the helper).
    pub fn ask<T>(&self, ask: impl FnOnce() -> T) -> Option<T> {
        let s = &self.state;
        let mut now = s.state.load(Ordering::SeqCst);
        loop {
            if now == GONE {
                (s.leave)();
                return None;
            }
            match s.state.compare_exchange(now, ASKING, Ordering::SeqCst, Ordering::SeqCst) {
                Ok(_) => break,
                Err(seen) => now = seen,
            }
        }
        let out = ask();
        if s.state.compare_exchange(ASKING, ANSWERED, Ordering::SeqCst, Ordering::SeqCst).is_err() {
            // The program ended first and the watch is leaving: drop the answer
            // (the saved question comes back on the next start) and change
            // nothing until `leave` has run; in the helper it never returns.
            let (lock, cv) = &s.left;
            let mut done = lock.lock().unwrap_or_else(|e| e.into_inner());
            while !*done {
                done = cv.wait(done).unwrap_or_else(|e| e.into_inner());
            }
            return None;
        }
        Some(out)
    }

    #[cfg(test)]
    fn is_gone(&self) -> bool {
        self.state.state.load(Ordering::SeqCst) == GONE
    }

    #[cfg(test)]
    fn join(mut self) {
        if let Some(t) = self.thread.take() {
            t.join().unwrap();
        }
    }
}

/// What the startup pass did (for tests and logs).
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Summary {
    pub built: usize,
    pub asked: bool,
    pub queued: usize,
    pub sent: usize,
    pub rejected: usize,
    pub kept: usize,
}

impl Reporter {
    pub fn mode(&self) -> Mode {
        store::read_mode(&self.paths)
    }

    /// Changing to `Never` also clears reports that have not been sent.
    pub fn set_mode(&self, m: Mode) -> std::io::Result<()> {
        store::write_mode(&self.paths, m)
    }

    pub fn log_dir(&self) -> &Path {
        &self.paths.log_dir
    }

    pub fn open_log_folder(&self) -> bool {
        platform::open_folder(&self.paths.log_dir)
    }

    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }

    /// Records an error the program survived. Only writes a local file; the
    /// question comes on the next start. `code` comes from the program's own
    /// table (`E0000` when it has none).
    #[track_caller]
    pub fn error(&self, code: &str) {
        let loc = std::panic::Location::caller();
        self.error_at(code, &format!("{}:{}:{}", loc.file(), loc.line(), loc.column()));
    }

    pub fn error_at(&self, code: &str, raw_location: &str) {
        let _ = std::fs::write(&self.marker.last, raw_location);
        let Some(n) = first_error(code, raw_location) else { return };
        let pid = std::process::id();
        let _ = store::write_pending(
            &self.paths.pending(),
            &format!("{}-{pid}-{n}-{}-error", store::unix_now(), code_tag(code)),
            &store::Pending {
                kind: "error".into(),
                code: code.into(),
                version: self.cfg.version.clone(),
                location: raw_location.into(),
                backtrace: String::new(),
            },
        );
    }

    /// The process this reporter watches (itself, or mpv for the helper).
    fn marker_pid(&self) -> u32 {
        self.marker
            .path
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(|n| n.strip_prefix("run-"))
            .and_then(|n| n.split('-').next())
            .and_then(|n| n.parse().ok())
            .unwrap_or(0)
    }

    /// Normal exit: removes the run marker.
    pub fn finish(&self) {
        self.marker.remove();
    }

    /// Starts the next-start pass on its own thread: asks with the native
    /// preview window when the mode is "ask", then uploads the queue.
    pub fn startup_check(&'static self) {
        let _ = std::thread::Builder::new().name("azu-report".into()).spawn(move || {
            std::thread::sleep(self.cfg.ask_delay);
            let name = self.cfg.display_name.clone();
            self.process(
                platform::hardware,
                |reps| dialog::show(&name, reps),
                |r| upload::send(&self.endpoint, r),
                &|pid, created| platform::is_alive(pid, created),
            );
        });
        self.selftest_later();
    }

    /// The whole startup pass with swappable parts (tests use fakes).
    pub fn process(
        &self,
        hardware: impl FnOnce() -> Hardware,
        ask: impl FnOnce(&[Report]) -> Option<Decision>,
        send: impl Fn(&Report) -> upload::Outcome,
        alive: &dyn Fn(u32, u64) -> bool,
    ) -> Summary {
        self.process_with(hardware, ask, send, alive, alive)
    }

    /// `process` with a separate check for the pass lock's owner. The mpv
    /// helper counts markers from before the last boot as alive (it cannot
    /// tell a shutdown from a power cut), but a lock left by a helper that
    /// ended before a reboot must still be taken over.
    pub fn process_with(
        &self,
        hardware: impl FnOnce() -> Hardware,
        ask: impl FnOnce(&[Report]) -> Option<Decision>,
        send: impl Fn(&Report) -> upload::Outcome,
        alive: &dyn Fn(u32, u64) -> bool,
        lock_alive: &dyn Fn(u32, u64) -> bool,
    ) -> Summary {
        let mut sum = Summary::default();
        if !self.enabled {
            return sum;
        }
        let p = &self.paths;
        // One copy at a time: another copy started at the same moment leaves
        // everything to the one holding the lock.
        let token = format!("{} {}", std::process::id(), platform::current_created());
        let Some(_lock) = store::try_lock(p, &token, lock_alive) else { return sum };
        store::prune_crash_files(&p.log_dir);
        let mut pending = marker::scan(&p.run(), &self.marker, &self.cfg.version, alive);
        let from_markers = pending.len();
        let (records, taken) = store::take_pending_files(p, self.marker_pid());
        pending.extend(records);
        let mode = self.mode();

        // Reports built by an earlier pass whose question was never answered
        // (the program ended while the preview window was open).
        let mut reports: Vec<Report> = store::take_asking(p);
        if !pending.is_empty() {
            let hw = hardware();
            for rec in &pending {
                let version = if schema::schema().valid_version(&rec.version) { &rec.version } else { &self.cfg.version };
                if let Ok(r) =
                    report::build(&self.cfg.app, version, &rec.kind, &rec.code, &rec.location, &rec.backtrace, &hw)
                {
                    if !reports.iter().any(|x| x.fingerprint == r.fingerprint && x.kind == r.kind) {
                        reports.push(r);
                    }
                }
            }
        }
        // Built without crashing: keep the reports until the user has decided,
        // then drop the raw records. If they cannot be kept, do not ask now
        // (an unanswered question would be lost): put this pass's records
        // back, and write the ones from markers (scanning removed those) as
        // pending records.
        if !store::save_asking(p, &reports) {
            store::untake(&taken);
            for (i, rec) in pending[..from_markers].iter().enumerate() {
                let name = format!("{}-0-{i}-{}-{}", store::unix_now(), code_tag(&rec.code), code_tag(&rec.kind));
                let _ = store::write_pending(&p.pending(), &name, rec);
            }
            return sum;
        }
        store::finish_processing(p);
        sum.built = reports.len();
        if let Some(last) = reports.last() {
            store::save_last(p, last);
        }
        if mode == Mode::Never {
            store::clear_asking(p);
            store::clear_queue(p);
            return sum;
        }
        reports.retain(|r| !store::handled_today(p, r));

        let mut approved: Vec<Report> = Vec::new();
        if !reports.is_empty() {
            let go = match mode {
                Mode::Auto => true,
                Mode::Ask => {
                    sum.asked = true;
                    match ask(&reports) {
                        Some(d) if d.send => {
                            if d.always {
                                let _ = self.set_mode(Mode::Auto);
                            }
                            true
                        }
                        _ => false,
                    }
                }
                Mode::Never => false,
            };
            for r in &reports {
                store::mark_handled(p, r);
            }
            if go {
                sum.queued = reports.len();
                approved = reports;
            }
        }
        store::clear_asking(p);

        // Older reports first, then the new ones. The consent file is read
        // again before every upload: another copy may have just turned
        // reporting off. After the first network failure nothing more is
        // tried; new reports wait in the queue (at most 5, 7 days).
        let mut offline = false;
        for (file, r) in store::queued(p) {
            if offline || self.mode() == Mode::Never {
                sum.kept += 1;
                continue;
            }
            match send(&r) {
                upload::Outcome::Done => {
                    let _ = std::fs::remove_file(file);
                    sum.sent += 1;
                }
                upload::Outcome::Rejected(_) => {
                    let _ = std::fs::remove_file(file);
                    sum.rejected += 1;
                }
                upload::Outcome::Retry => {
                    offline = true;
                    sum.kept += 1;
                }
            }
        }
        for r in &approved {
            if self.mode() == Mode::Never {
                break;
            }
            let outcome = if offline { upload::Outcome::Retry } else { send(r) };
            match outcome {
                upload::Outcome::Done => sum.sent += 1,
                upload::Outcome::Rejected(_) => sum.rejected += 1,
                upload::Outcome::Retry => {
                    offline = true;
                    if store::enqueue(p, r).is_ok() {
                        sum.kept += 1;
                    }
                }
            }
        }
        if self.mode() == Mode::Never {
            store::clear_queue(p);
        }
        sum
    }

    /// GitHub "new issue" page with the program, version and the last error
    /// filled in. No free text: the user pastes logs themselves if they want.
    pub fn issue_url(&self) -> String {
        let last = store::load_last(&self.paths);
        issue_url(&self.cfg.issue_repo, &self.cfg.app, &self.cfg.version, last.as_ref())
    }

    pub fn open_issue(&self) -> bool {
        platform::open_url(&self.issue_url())
    }

    fn selftest_now(&self) {
        if std::env::var(SELFTEST_ENV).as_deref() == Ok("panic-main") {
            panic!("azu-report selftest: panic during start");
        }
    }

    fn selftest_later(&'static self) {
        let Ok(what) = std::env::var(SELFTEST_ENV) else { return };
        let _ = std::thread::Builder::new().name("azu-report-selftest".into()).spawn(move || {
            std::thread::sleep(Duration::from_secs(4));
            match what.as_str() {
                "panic-thread" => panic!("azu-report selftest: panic in a thread"),
                "error" => self.error("E0000"),
                "abort" => std::process::abort(),
                _ => {}
            }
        });
    }
}

fn code_tag(code: &str) -> String {
    code.chars().filter(|c| c.is_ascii_alphanumeric()).take(8).collect()
}

fn enc(s: &str) -> String {
    let mut o = String::new();
    for b in s.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => o.push(*b as char),
            _ => o.push_str(&format!("%{b:02X}")),
        }
    }
    o
}

pub fn issue_url(repo: &str, app: &str, version: &str, last: Option<&Report>) -> String {
    let (title, body) = match last {
        Some(r) => (
            format!("[錯誤] {} {} {}", r.app, r.version, r.code),
            format!(
                "程式：{}\n版本：{}\n種類：{}\n錯誤代碼：{}\n位置：{}\n系統：{}\n處理器：{}\n顯示卡：{}\n記憶體：{}\n指紋：{}\n\n發生了什麼事：\n\n\n（要附完整紀錄的話，請先自己看過內容，確認沒有不想公開的檔名或路徑，再貼在這裡。）\n",
                r.app,
                r.version,
                r.kind,
                r.code,
                if r.location.is_empty() { "（沒有）" } else { &r.location },
                r.os,
                r.cpu,
                r.gpu,
                r.ram,
                r.fingerprint
            ),
        ),
        None => (
            format!("[問題] {app} {version}"),
            format!(
                "程式：{app}\n版本：{version}\n\n發生了什麼事：\n\n\n（要附完整紀錄的話，請先自己看過內容，確認沒有不想公開的檔名或路徑，再貼在這裡。）\n"
            ),
        ),
    };
    format!("https://github.com/{repo}/issues/new?title={}&body={}", enc(&title), enc(&body))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn endpoint_is_the_deployed_worker_and_tests_never_reach_it_by_mistake() {
        let u = upload::parse_url(ENDPOINT).unwrap();
        assert!(u.https);
        assert_eq!(u.host, "azu-report.subtitle-site.workers.dev");
        assert_eq!(u.port, 443);
        assert_eq!(u.path, "/v1/report");
        assert_eq!(endpoint_for(None), ENDPOINT);
        assert_eq!(endpoint_for(Some("http://127.0.0.1:8787/v1/report".into())), "http://127.0.0.1:8787/v1/report");
        // A test override that is not this computer goes nowhere, not to the real server.
        assert_eq!(endpoint_for(Some("https://example.com/v1/report".into())), NOWHERE);
        assert_eq!(endpoint_for(Some(String::new())), NOWHERE);
    }

    fn reporter(base: &Path) -> Reporter {
        let mut cfg = Config::new("AzuMeowClean", "阿梓喵清", "12.0.2-azu.1", "xupejcj6046-cmd/AzuMeowClean");
        cfg.base_dir = Some(base.join("base"));
        cfg.log_dir = Some(base.join("logs"));
        let paths = store::Paths { base: base.join("base"), log_dir: base.join("logs") };
        paths.ensure();
        let marker = marker::Marker::for_run(&paths.run(), std::process::id(), 42);
        std::fs::write(&marker.path, "version=12.0.2-azu.1\n").unwrap();
        Reporter { cfg, paths, marker, endpoint: "http://127.0.0.1:9/v1/report".into(), enabled: true }
    }

    fn hw() -> Hardware {
        Hardware {
            os: "Windows 11 26300".into(),
            cpu: "AMD Ryzen 7 7800X3D".into(),
            gpu: "NVIDIA GeForce RTX 4070".into(),
            ram: "32GB 級".into(),
        }
    }

    fn panic_record(r: &Reporter, loc: &str) {
        store::write_pending(
            &r.paths.pending(),
            &format!("{}-1-{}", store::unix_now(), loc.len()),
            &store::Pending {
                kind: "panic".into(),
                code: "E0000".into(),
                version: r.cfg.version.clone(),
                location: loc.into(),
                backtrace: "  0: std::panicking::x\n  1: krokiet::model::load\n".into(),
            },
        )
        .unwrap();
    }

    #[test]
    fn ask_mode_shows_preview_then_sends_on_yes() {
        let t = tempfile::tempdir().unwrap();
        let r = reporter(t.path());
        panic_record(&r, r"C:\Users\王曦\x\krokiet\src\model.rs:214:9");
        let shown = std::cell::RefCell::new(Vec::new());
        let sent = AtomicUsize::new(0);
        let s = r.process(
            hw,
            |reps| {
                shown.borrow_mut().extend_from_slice(reps);
                Some(Decision { send: true, always: false })
            },
            |rep| {
                assert!(!rep.to_json().contains("王曦"));
                sent.fetch_add(1, Ordering::SeqCst);
                upload::Outcome::Done
            },
            &|_, _| false,
        );
        assert!(s.asked);
        assert_eq!(s.sent, 1);
        assert_eq!(shown.borrow()[0].location, "krokiet/src/model.rs:214");
        assert_eq!(shown.borrow()[0].frames, vec!["krokiet::model::load"]);
        assert_eq!(r.mode(), Mode::Ask);
        // Same fingerprint again today: not asked again.
        panic_record(&r, r"C:\Users\王曦\x\krokiet\src\model.rs:214:9");
        let s2 = r.process(hw, |_| panic!("should not ask"), |_| upload::Outcome::Done, &|_, _| false);
        assert!(!s2.asked);
    }

    #[test]
    fn no_means_nothing_queued() {
        let t = tempfile::tempdir().unwrap();
        let r = reporter(t.path());
        panic_record(&r, "krokiet/src/a.rs:1");
        let s = r.process(hw, |_| Some(Decision { send: false, always: false }), |_| panic!("no send"), &|_, _| false);
        assert_eq!(s.queued, 0);
        assert!(store::queued(&r.paths).is_empty());
    }

    #[test]
    fn always_switches_to_auto() {
        let t = tempfile::tempdir().unwrap();
        let r = reporter(t.path());
        panic_record(&r, "krokiet/src/a.rs:1");
        r.process(hw, |_| Some(Decision { send: true, always: true }), |_| upload::Outcome::Done, &|_, _| false);
        assert_eq!(r.mode(), Mode::Auto);
        panic_record(&r, "krokiet/src/b.rs:2");
        let s = r.process(hw, |_| panic!("auto: no question"), |_| upload::Outcome::Done, &|_, _| false);
        assert_eq!(s.sent, 1);
    }

    #[test]
    fn offline_keeps_queue_and_never_clears_it() {
        let t = tempfile::tempdir().unwrap();
        let r = reporter(t.path());
        r.set_mode(Mode::Auto).unwrap();
        panic_record(&r, "krokiet/src/a.rs:1");
        let s = r.process(hw, |_| None, |_| upload::Outcome::Retry, &|_, _| false);
        assert_eq!(s.kept, 1);
        assert_eq!(store::queued(&r.paths).len(), 1);
        r.set_mode(Mode::Never).unwrap();
        assert!(store::queued(&r.paths).is_empty());
        panic_record(&r, "krokiet/src/c.rs:1");
        let s = r.process(hw, |_| panic!("never"), |_| panic!("never"), &|_, _| false);
        assert_eq!(s.queued, 0);
    }

    #[test]
    fn dead_marker_reported_as_abnormal_exit() {
        let t = tempfile::tempdir().unwrap();
        let r = reporter(t.path());
        let dead = marker::Marker::for_run(&r.paths.run(), 999, 1);
        std::fs::write(&dead.path, "version=12.0.1\n").unwrap();
        let got = std::cell::RefCell::new(Vec::new());
        r.process(hw, |reps| {
            got.borrow_mut().extend_from_slice(reps);
            None
        }, |_| upload::Outcome::Done, &|_, _| false);
        assert_eq!(got.borrow().len(), 1);
        assert_eq!(got.borrow()[0].kind, "abnormal_exit");
        assert_eq!(got.borrow()[0].version, "12.0.1");
    }

    #[test]
    fn copied_folder_to_another_account_does_not_send() {
        // Another account = another %LOCALAPPDATA%. The program folder (with logs)
        // is copied, consent is not: mode is "ask" and nothing goes out unasked.
        let t = tempfile::tempdir().unwrap();
        let first = reporter(&t.path().join("account1"));
        first.set_mode(Mode::Auto).unwrap();
        let mut cfg = first.cfg.clone();
        cfg.base_dir = Some(t.path().join("account2").join("base"));
        let paths = store::Paths { base: t.path().join("account2/base"), log_dir: first.paths.log_dir.clone() };
        paths.ensure();
        let marker = marker::Marker::for_run(&paths.run(), std::process::id(), 43);
        let second = Reporter { cfg, paths, marker, endpoint: first.endpoint.clone(), enabled: true };
        assert_eq!(second.mode(), Mode::Ask);
        panic_record(&second, "krokiet/src/a.rs:1");
        let s = second.process(hw, |_| None, |_| panic!("must not send"), &|_, _| false);
        assert!(s.asked);
        assert_eq!(s.sent, 0);
    }

    #[test]
    fn issue_url_has_no_free_text() {
        let rep = report::build("AzuMeowClean", "12.0.2", "panic", "E1203", "krokiet/src/model.rs:214", "", &hw()).unwrap();
        let u = issue_url("xupejcj6046-cmd/AzuMeowClean", "AzuMeowClean", "12.0.2", Some(&rep));
        assert!(u.starts_with("https://github.com/xupejcj6046-cmd/AzuMeowClean/issues/new?title="));
        assert!(u.contains("E1203"));
        assert!(!u.contains(' '));
    }

    #[test]
    fn end_session_removes_marker() {
        #[cfg(windows)]
        {
            let t = tempfile::tempdir().unwrap();
            let m = marker::create(&t.path().join("run"), "1.0.0");
            std::fs::write(&m.panicked, "1").unwrap();
            platform::start_end_session_listener(m.files());
            let mut h = None;
            for _ in 0..50 {
                h = platform::listener_window();
                if h.is_some() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            let h = h.expect("listener window");
            assert!(!platform::session_ending());
            assert_eq!(unsafe { platform::send_end_session(h) }, 1);
            assert!(!m.path.exists());
            assert!(!m.panicked.exists());
            // From now on a panic is the program being torn down, not a crash.
            assert!(platform::session_ending());
        }
    }

    #[test]
    fn closed_while_asking_asks_again_next_time() {
        let t = tempfile::tempdir().unwrap();
        let r = reporter(t.path());
        panic_record(&r, "krokiet/src/a.rs:1");
        // The program ends while the preview is open: the question never returns.
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            r.process(hw, |_| panic!("program ended"), |_| upload::Outcome::Done, &|_, _| false)
        }));
        assert!(res.is_err());
        assert!(r.paths.asking().exists(), "built reports are kept until answered");
        let asked = std::cell::Cell::new(0);
        let s = r.process(
            hw,
            |reps| {
                asked.set(reps.len());
                Some(Decision { send: true, always: false })
            },
            |_| upload::Outcome::Done,
            &|_, _| false,
        );
        assert_eq!(asked.get(), 1);
        assert_eq!(s.sent, 1);
        assert!(!r.paths.asking().exists());
    }

    #[test]
    fn a_second_copy_leaves_the_pass_to_the_lock_holder() {
        let t = tempfile::tempdir().unwrap();
        let r = reporter(t.path());
        panic_record(&r, "krokiet/src/a.rs:1");
        std::fs::write(r.paths.lock(), "999999 7").unwrap();
        // Lock holder still running: this copy does nothing and leaves the records.
        let s = r.process(hw, |_| panic!("no ask"), |_| panic!("no send"), &|pid, _| pid == 999999);
        assert_eq!(s, Summary::default());
        assert_eq!(store::take_pending(&r.paths, 0).len(), 1);
        store::finish_processing(&r.paths);
        // Lock holder gone: the lock is taken over (and released afterwards).
        panic_record(&r, "krokiet/src/b.rs:2");
        let s = r.process(hw, |_| Some(Decision { send: true, always: false }), |_| upload::Outcome::Done, &|_, _| false);
        assert_eq!(s.sent, 1);
        assert!(!r.paths.lock().exists());
    }

    #[test]
    fn turning_reporting_off_elsewhere_stops_uploads_at_once() {
        let t = tempfile::tempdir().unwrap();
        let r = reporter(t.path());
        r.set_mode(Mode::Auto).unwrap();
        for loc in ["krokiet/src/a.rs:1", "krokiet/src/b.rs:2", "krokiet/src/c.rs:3"] {
            panic_record(&r, loc);
        }
        let sent = AtomicUsize::new(0);
        let s = r.process(
            hw,
            |_| panic!("auto mode does not ask"),
            |_| {
                // Another copy switches to "never" right after the first upload.
                sent.fetch_add(1, Ordering::SeqCst);
                store::write_mode(&r.paths, Mode::Never).unwrap();
                upload::Outcome::Done
            },
            &|_, _| false,
        );
        assert_eq!(sent.load(Ordering::SeqCst), 1);
        assert_eq!(s.sent, 1);
        assert!(store::queued(&r.paths).is_empty());
    }

    #[test]
    fn six_approved_reports_are_all_sent_when_online() {
        let t = tempfile::tempdir().unwrap();
        let r = reporter(t.path());
        r.set_mode(Mode::Auto).unwrap();
        for i in 0..6 {
            panic_record(&r, &format!("krokiet/src/f{i}.rs:{i}"));
        }
        let s = r.process(hw, |_| None, |_| upload::Outcome::Done, &|_, _| false);
        assert_eq!(s.sent, 6, "the 5-report limit is for the offline queue only");
    }

    #[test]
    fn offline_stops_after_first_failure_and_queues_the_rest() {
        let t = tempfile::tempdir().unwrap();
        let r = reporter(t.path());
        r.set_mode(Mode::Auto).unwrap();
        for i in 0..3 {
            panic_record(&r, &format!("krokiet/src/g{i}.rs:{i}"));
        }
        let tries = AtomicUsize::new(0);
        let s = r.process(
            hw,
            |_| None,
            |_| {
                tries.fetch_add(1, Ordering::SeqCst);
                upload::Outcome::Retry
            },
            &|_, _| false,
        );
        assert_eq!(tries.load(Ordering::SeqCst), 1);
        assert_eq!(s.kept, 3);
        assert_eq!(store::queued(&r.paths).len(), 3);
    }

    #[test]
    fn records_of_the_current_run_wait_for_the_next_start() {
        let t = tempfile::tempdir().unwrap();
        let r = reporter(t.path());
        r.set_mode(Mode::Auto).unwrap();
        r.error_at("E1001", "krokiet/src/a.rs:1:1");
        let s = r.process(hw, |_| None, |_| panic!("not this run"), &|_, _| false);
        assert_eq!(s.built, 0);
        assert_eq!(store::take_pending(&r.paths, 0).len(), 1, "still there for the next start");
    }

    /// A watch whose program "ends" when `end` is sent; `left` counts `leave`.
    fn watch() -> (TargetWatch, std::sync::mpsc::Sender<bool>, Arc<AtomicUsize>) {
        let (end, ended) = std::sync::mpsc::channel::<bool>();
        let left = Arc::new(AtomicUsize::new(0));
        let l = Arc::clone(&left);
        let w = TargetWatch::start(move || ended.recv().unwrap_or(false), move || {
            l.fetch_add(1, Ordering::SeqCst);
        });
        (w, end, left)
    }

    #[test]
    fn helper_leaves_when_the_program_ends_with_the_question_open() {
        let (w, end, left) = watch();
        let seen = w.ask(|| {
            end.send(true).unwrap();
            // The window stays open until the watch reacts.
            let t = std::time::Instant::now();
            while left.load(Ordering::SeqCst) == 0 && t.elapsed() < Duration::from_secs(30) {
                std::thread::sleep(Duration::from_millis(5));
            }
            // An answer given now is too late: the watch already chose to leave.
            "send"
        });
        assert_eq!(seen, None);
        w.join();
        assert_eq!(left.load(Ordering::SeqCst), 1, "left once");
    }

    #[test]
    fn helper_does_not_ask_after_the_program_ended() {
        let (w, end, left) = watch();
        end.send(true).unwrap();
        let t = std::time::Instant::now();
        while !w.is_gone() && t.elapsed() < Duration::from_secs(30) {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(left.load(Ordering::SeqCst), 0, "nothing open yet");
        assert_eq!(w.ask(|| panic!("no window after the program ended")), None::<()>);
        assert_eq!(left.load(Ordering::SeqCst), 1);
        w.join();
    }

    #[test]
    fn helper_stays_after_an_answer_or_without_a_watch() {
        let (w, end, left) = watch();
        assert_eq!(w.ask(|| 7), Some(7));
        end.send(true).unwrap();
        w.join();
        assert_eq!(left.load(Ordering::SeqCst), 0, "answered: uploads may still run");
        // The program cannot be watched: the question works as before.
        let (w, end, left) = watch();
        end.send(false).unwrap();
        assert_eq!(w.ask(|| 8), Some(8));
        w.join();
        assert_eq!(left.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn a_lock_left_before_a_reboot_is_taken_over_by_the_helper() {
        let t = tempfile::tempdir().unwrap();
        let r = reporter(t.path());
        panic_record(&r, "krokiet/src/a.rs:1");
        std::fs::write(r.paths.lock(), "999999 7").unwrap();
        // The helper counts everything from before the boot as alive for
        // markers; the lock owner is checked against the real processes.
        let s = r.process_with(
            hw,
            |_| Some(Decision { send: true, always: false }),
            |_| upload::Outcome::Done,
            &|_, _| true,
            &|_, _| false,
        );
        assert_eq!(s.sent, 1);
        assert!(!r.paths.lock().exists());
    }

    #[test]
    fn records_stay_when_the_question_cannot_be_saved() {
        let t = tempfile::tempdir().unwrap();
        let r = reporter(t.path());
        panic_record(&r, "krokiet/src/a.rs:1");
        // A marker left by a run that ended abnormally: scanning removes it.
        std::fs::write(r.paths.run().join("run-123-456.marker"), "version=12.0.2-azu.1\n").unwrap();
        // asking.json cannot be written (a folder is in the way).
        std::fs::create_dir_all(r.paths.asking()).unwrap();
        let s = r.process(hw, |_| panic!("no question that could be lost"), |_| panic!("no send"), &|_, _| false);
        assert_eq!(s.built, 0);
        assert!(!r.paths.lock().exists());
        std::fs::remove_dir(r.paths.asking()).unwrap();
        let asked = std::cell::Cell::new(0);
        let s = r.process(
            hw,
            |_| {
                asked.set(asked.get() + 1);
                Some(Decision { send: true, always: false })
            },
            |_| upload::Outcome::Done,
            &|_, _| false,
        );
        assert_eq!(asked.get(), 1, "the records came back for the next start");
        assert_eq!(s.sent, 2, "the panic and the abnormal exit");
    }
}
