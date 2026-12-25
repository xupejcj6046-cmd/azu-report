//! Files under `%LOCALAPPDATA%\<App>\azu-report\`: consent, pending records,
//! queue, run markers, sent log. None of these travel with the program folder
//! or with exported settings.

use crate::report::Report;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const QUEUE_MAX: usize = 5;
pub const QUEUE_MAX_AGE: Duration = Duration::from_secs(7 * 24 * 3600);
pub const CRASH_FILES_MAX: usize = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    /// Ask every time (default).
    #[default]
    Ask,
    /// Send without asking.
    Auto,
    /// Never send.
    Never,
}

#[derive(Debug, Clone)]
pub struct Paths {
    pub base: PathBuf,
    pub log_dir: PathBuf,
}

impl Paths {
    pub fn consent(&self) -> PathBuf {
        self.base.join("consent.json")
    }
    pub fn pending(&self) -> PathBuf {
        self.base.join("pending")
    }
    pub fn queue(&self) -> PathBuf {
        self.base.join("queue")
    }
    pub fn run(&self) -> PathBuf {
        self.base.join("run")
    }
    pub fn sent(&self) -> PathBuf {
        self.base.join("sent.json")
    }
    pub fn last(&self) -> PathBuf {
        self.base.join("last.json")
    }
    /// Held while one process runs the startup pass (see `try_lock`).
    pub fn lock(&self) -> PathBuf {
        self.base.join("pass.lock")
    }
    /// Reports already built but not decided on yet (the preview window was
    /// open when the program ended).
    pub fn asking(&self) -> PathBuf {
        self.pending().join("asking.json")
    }
    pub fn ensure(&self) {
        for d in [self.base.clone(), self.pending(), self.queue(), self.run(), self.log_dir.clone()] {
            let _ = fs::create_dir_all(d);
        }
    }
}

/// `%LOCALAPPDATA%\<app>\azu-report`.
pub fn default_base(app: &str) -> Option<PathBuf> {
    let local = std::env::var_os("LOCALAPPDATA")?;
    if local.is_empty() {
        return None;
    }
    Some(PathBuf::from(local).join(app).join("azu-report"))
}

/// `logs\` next to the exe when writable, else `%LOCALAPPDATA%\<app>\logs`.
pub fn default_log_dir(app: &str) -> PathBuf {
    if let Some(dir) = std::env::current_exe().ok().and_then(|e| e.parent().map(|p| p.join("logs"))) {
        if fs::create_dir_all(&dir).is_ok() && writable(&dir) {
            return dir;
        }
    }
    let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    local.join(app).join("logs")
}

fn writable(dir: &Path) -> bool {
    let probe = dir.join(format!(".azu-write-test-{}", std::process::id()));
    let ok = fs::write(&probe, b"x").is_ok();
    let _ = fs::remove_file(&probe);
    ok
}

#[derive(Serialize, Deserialize)]
struct ConsentFile {
    mode: Mode,
}

pub fn read_mode(p: &Paths) -> Mode {
    fs::read_to_string(p.consent())
        .ok()
        .and_then(|s| serde_json::from_str::<ConsentFile>(&s).ok())
        .map(|c| c.mode)
        .unwrap_or_default()
}

pub fn write_mode(p: &Paths, mode: Mode) -> std::io::Result<()> {
    p.ensure();
    write_atomic(&p.consent(), serde_json::to_string(&ConsentFile { mode }).unwrap().as_bytes())?;
    if mode == Mode::Never {
        clear_queue(p);
        clear_pending(p);
    }
    Ok(())
}

pub fn write_atomic(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let tmp = path.with_extension(format!("tmp{}", std::process::id()));
    fs::write(&tmp, data)?;
    fs::rename(&tmp, path)
}

pub fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// UTC "YYYY-MM-DD".
pub fn day(unix: u64) -> String {
    let (y, m, d) = civil(unix / 86400);
    format!("{y:04}-{m:02}-{d:02}")
}

/// UTC "YYYYMMDD-HHMMSS".
pub fn stamp(unix: u64) -> String {
    let (y, m, d) = civil(unix / 86400);
    let s = unix % 86400;
    format!("{y:04}{m:02}{d:02}-{:02}{:02}{:02}", s / 3600, s / 60 % 60, s % 60)
}

fn civil(days: u64) -> (i64, u32, u32) {
    // Howard Hinnant's days_from_civil inverse.
    let z = days as i64 + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

// ---------------------------------------------------------------- pending

/// A raw local record, written by the panic hook, `record_error` or the
/// startup scan. It may hold paths and messages: it never leaves the computer
/// as is, only through `report::build`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pending {
    pub kind: String,
    pub code: String,
    pub version: String,
    pub location: String,
    pub backtrace: String,
}

impl Pending {
    pub fn encode(&self) -> String {
        let one = |s: &str| s.replace(['\r', '\n'], " ");
        format!(
            "azu-report-pending 1\nkind={}\ncode={}\nversion={}\nlocation={}\n---\n{}",
            one(&self.kind),
            one(&self.code),
            one(&self.version),
            one(&self.location),
            self.backtrace
        )
    }

    pub fn decode(text: &str) -> Option<Pending> {
        let (head, body) = text.split_once("\n---\n").unwrap_or((text, ""));
        let mut lines = head.lines();
        if lines.next()? != "azu-report-pending 1" {
            return None;
        }
        let mut p = Pending {
            kind: String::new(),
            code: String::new(),
            version: String::new(),
            location: String::new(),
            backtrace: body.to_string(),
        };
        for l in lines {
            let (k, v) = l.split_once('=')?;
            match k {
                "kind" => p.kind = v.to_string(),
                "code" => p.code = v.to_string(),
                "version" => p.version = v.to_string(),
                "location" => p.location = v.to_string(),
                _ => {}
            }
        }
        if p.kind.is_empty() || p.version.is_empty() {
            return None;
        }
        Some(p)
    }
}

/// Writes one pending record. Used by the panic hook: no locks, no network.
/// Writes a pending record under a temporary name and renames it when it is
/// complete, so a startup pass running at the same moment never reads half a
/// record. An existing record of the same name is never touched.
pub fn write_pending(dir: &Path, name_hint: &str, p: &Pending) -> std::io::Result<PathBuf> {
    let _ = fs::create_dir_all(dir);
    let tmp = dir.join(format!("{name_hint}.tmp{}", std::process::id()));
    {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(p.encode().as_bytes())?;
    }
    for i in 0..100 {
        let path = if i == 0 { dir.join(format!("{name_hint}.pending")) } else { dir.join(format!("{name_hint}-{i}.pending")) };
        if path.exists() {
            continue;
        }
        return match fs::rename(&tmp, &path) {
            Ok(()) => Ok(path),
            Err(e) => {
                let _ = fs::remove_file(&tmp);
                Err(e)
            }
        };
    }
    let _ = fs::remove_file(&tmp);
    Err(std::io::Error::new(std::io::ErrorKind::AlreadyExists, "pending name"))
}

/// Takes all pending records. Each file is renamed to `.processing` first; a
/// `.processing` file left by an earlier run means building that report crashed
/// the program, so it is dropped instead of retried.
///
/// Records of the run being started (`current_pid`, the second part of the
/// file name) are left for the next start: the question is always about an
/// earlier run, never about something that just happened.
pub fn take_pending(p: &Paths, current_pid: u32) -> Vec<Pending> {
    take_pending_files(p, current_pid).0
}

/// `take_pending`, also giving the `.processing` files this call made, so
/// they can be put back (`untake`) without touching another copy's.
pub fn take_pending_files(p: &Paths, current_pid: u32) -> (Vec<Pending>, Vec<PathBuf>) {
    let mut out = Vec::new();
    let mut taken = Vec::new();
    let Ok(rd) = fs::read_dir(p.pending()) else { return (out, taken) };
    let mut files: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
    files.sort();
    for f in files {
        match f.extension().and_then(|e| e.to_str()) {
            Some("processing") => {
                let _ = fs::remove_file(&f);
            }
            Some("pending") => {
                if pending_pid(&f) == Some(current_pid) {
                    continue;
                }
                let proc = f.with_extension("processing");
                if fs::rename(&f, &proc).is_err() {
                    continue;
                }
                taken.push(proc.clone());
                if let Ok(text) = fs::read_to_string(&proc) {
                    if let Some(rec) = Pending::decode(&text) {
                        out.push(rec);
                    }
                }
                // Keep the .processing file until the caller has built the reports.
            }
            _ => {}
        }
    }
    (out, taken)
}

fn pending_pid(f: &Path) -> Option<u32> {
    f.file_name()?.to_str()?.split('-').nth(1)?.parse().ok()
}

/// Puts files from `take_pending_files` back as pending records.
pub fn untake(files: &[PathBuf]) {
    for f in files {
        let _ = fs::rename(f, f.with_extension("pending"));
    }
}

/// Called after the reports have been built without crashing.
pub fn finish_processing(p: &Paths) {
    if let Ok(rd) = fs::read_dir(p.pending()) {
        for e in rd.flatten() {
            if e.path().extension().and_then(|x| x.to_str()) == Some("processing") {
                let _ = fs::remove_file(e.path());
            }
        }
    }
}

/// Reports built by an earlier pass that ended before the user answered.
pub fn take_asking(p: &Paths) -> Vec<Report> {
    let v: Vec<Report> = fs::read_to_string(p.asking())
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    v.into_iter().filter(|r| r.validate().is_ok()).collect()
}

/// False when the reports could not be written (the caller keeps the raw records).
pub fn save_asking(p: &Paths, reports: &[Report]) -> bool {
    if reports.is_empty() {
        clear_asking(p);
        return true;
    }
    match serde_json::to_string(reports) {
        Ok(s) => write_atomic(&p.asking(), s.as_bytes()).is_ok(),
        Err(_) => false,
    }
}

pub fn clear_asking(p: &Paths) {
    let _ = fs::remove_file(p.asking());
}

/// Only one process at a time runs the startup pass (several copies started
/// together would otherwise read the same records). The lock holds
/// "<pid> <start time>"; a lock whose process is gone is taken over.
pub struct PassLock {
    path: PathBuf,
    token: String,
}

impl Drop for PassLock {
    fn drop(&mut self) {
        if fs::read_to_string(&self.path).ok().as_deref() == Some(self.token.as_str()) {
            let _ = fs::remove_file(&self.path);
        }
    }
}

pub fn try_lock(p: &Paths, token: &str, alive: &dyn Fn(u32, u64) -> bool) -> Option<PassLock> {
    p.ensure();
    let path = p.lock();
    for _ in 0..3 {
        match fs::OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(mut f) => {
                if f.write_all(token.as_bytes()).is_err() {
                    drop(f);
                    let _ = fs::remove_file(&path);
                    return None;
                }
                return Some(PassLock { path, token: token.to_string() });
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                let held = fs::read_to_string(&path).unwrap_or_default();
                let owner = held.split_once(' ').and_then(|(a, b)| Some((a.parse::<u32>().ok()?, b.trim().parse::<u64>().ok()?)));
                match owner {
                    Some((pid, created)) if alive(pid, created) => return None,
                    // An empty file may be a lock being written right now
                    // (but not one left empty by a crash a minute ago).
                    None if held.is_empty() && !older_than(&path, Duration::from_secs(60)) => return None,
                    _ => {
                        if fs::read_to_string(&path).ok().as_deref() == Some(held.as_str()) {
                            let _ = fs::remove_file(&path);
                        }
                    }
                }
            }
            Err(_) => return None,
        }
    }
    None
}

fn older_than(path: &Path, age: Duration) -> bool {
    fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.elapsed().ok())
        .is_some_and(|e| e > age)
}

pub fn clear_pending(p: &Paths) {
    if let Ok(rd) = fs::read_dir(p.pending()) {
        for e in rd.flatten() {
            let _ = fs::remove_file(e.path());
        }
    }
}

// ---------------------------------------------------------------- queue

pub fn enqueue(p: &Paths, r: &Report) -> std::io::Result<()> {
    p.ensure();
    let name = format!("{}-{}-{}.json", unix_now(), r.fingerprint, r.kind);
    write_atomic(&p.queue().join(name), r.to_json().as_bytes())?;
    trim_queue(p);
    Ok(())
}

/// Queue files, oldest first, after dropping old and surplus ones.
pub fn queued(p: &Paths) -> Vec<(PathBuf, Report)> {
    trim_queue(p);
    let mut out = Vec::new();
    for f in queue_files(p) {
        match fs::read_to_string(&f).ok().and_then(|s| serde_json::from_str::<Report>(&s).ok()) {
            Some(r) if r.validate().is_ok() => out.push((f, r)),
            _ => {
                let _ = fs::remove_file(&f);
            }
        }
    }
    out
}

fn queue_files(p: &Paths) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = fs::read_dir(p.queue())
        .map(|rd| {
            rd.flatten()
                .map(|e| e.path())
                .filter(|x| x.extension().and_then(|e| e.to_str()) == Some("json"))
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    v
}

fn queued_at(path: &Path) -> Option<u64> {
    path.file_name()?.to_str()?.split('-').next()?.parse().ok()
}

fn trim_queue(p: &Paths) {
    let now = unix_now();
    let mut files = queue_files(p);
    files.retain(|f| match queued_at(f) {
        Some(t) if now.saturating_sub(t) <= QUEUE_MAX_AGE.as_secs() => true,
        _ => {
            let _ = fs::remove_file(f);
            false
        }
    });
    while files.len() > QUEUE_MAX {
        let _ = fs::remove_file(files.remove(0));
    }
}

pub fn clear_queue(p: &Paths) {
    for f in queue_files(p) {
        let _ = fs::remove_file(f);
    }
}

// ---------------------------------------------------------------- sent log

fn sent_key(r: &Report) -> String {
    format!("{}|{}", r.fingerprint, r.kind)
}

fn read_sent(p: &Paths) -> BTreeMap<String, String> {
    fs::read_to_string(p.sent()).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

/// True when this fingerprint and kind was already handled today.
pub fn handled_today(p: &Paths, r: &Report) -> bool {
    read_sent(p).get(&sent_key(r)).is_some_and(|d| *d == day(unix_now()))
}

pub fn mark_handled(p: &Paths, r: &Report) {
    let today = day(unix_now());
    let mut m = read_sent(p);
    m.retain(|_, d| *d == today);
    m.insert(sent_key(r), today);
    let _ = write_atomic(&p.sent(), serde_json::to_string(&m).unwrap().as_bytes());
}

pub fn save_last(p: &Paths, r: &Report) {
    let _ = write_atomic(&p.last(), r.to_json().as_bytes());
}

pub fn load_last(p: &Paths) -> Option<Report> {
    let r: Report = serde_json::from_str(&fs::read_to_string(p.last()).ok()?).ok()?;
    r.validate().ok().map(|_| r)
}

// ---------------------------------------------------------------- crash files

/// Keeps the newest `CRASH_FILES_MAX` `crash-*.txt` in the log folder.
pub fn prune_crash_files(log_dir: &Path) {
    let mut v: Vec<PathBuf> = fs::read_dir(log_dir)
        .map(|rd| {
            rd.flatten()
                .map(|e| e.path())
                .filter(|x| {
                    x.file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.starts_with("crash-") && n.ends_with(".txt"))
                })
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    while v.len() > CRASH_FILES_MAX {
        let _ = fs::remove_file(v.remove(0));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::report::{build, Hardware};

    fn paths() -> (tempfile::TempDir, Paths) {
        let t = tempfile::tempdir().unwrap();
        let p = Paths { base: t.path().join("base"), log_dir: t.path().join("logs") };
        p.ensure();
        (t, p)
    }

    fn rep(code: &str) -> Report {
        build("AzuMeowClean", "12.0.2", "panic", code, "", "", &Hardware::unknown()).unwrap()
    }

    #[test]
    fn default_mode_is_ask_and_never_clears_queue() {
        let (_t, p) = paths();
        assert_eq!(read_mode(&p), Mode::Ask);
        enqueue(&p, &rep("E0001")).unwrap();
        write_pending(&p.pending(), "x", &Pending {
            kind: "panic".into(),
            code: "E0000".into(),
            version: "1.0.0".into(),
            location: String::new(),
            backtrace: String::new(),
        })
        .unwrap();
        write_mode(&p, Mode::Never).unwrap();
        assert_eq!(read_mode(&p), Mode::Never);
        assert!(queued(&p).is_empty());
        assert!(take_pending(&p, 0).is_empty());
    }

    #[test]
    fn corrupt_consent_means_ask() {
        let (_t, p) = paths();
        fs::write(p.consent(), "{\"mode\":\"auto\"").unwrap();
        assert_eq!(read_mode(&p), Mode::Ask);
        fs::write(p.consent(), "{\"mode\":\"sometimes\"}").unwrap();
        assert_eq!(read_mode(&p), Mode::Ask);
    }

    #[test]
    fn queue_keeps_5_and_drops_old() {
        let (_t, p) = paths();
        for i in 0..8 {
            enqueue(&p, &rep(&format!("E000{i}"))).unwrap();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(queued(&p).len(), 5);
        let old = p.queue().join(format!("{}-0123456789abcdef-panic.json", unix_now() - 8 * 86400));
        fs::write(&old, rep("E0009").to_json()).unwrap();
        let q = queued(&p);
        assert!(q.iter().all(|(f, _)| *f != old));
        assert!(!old.exists());
    }

    #[test]
    fn tampered_queue_file_dropped() {
        let (_t, p) = paths();
        let mut r = rep("E0001");
        r.cpu = r"C:\Users\x".into();
        fs::write(p.queue().join(format!("{}-x-panic.json", unix_now())), serde_json::to_string(&r).unwrap()).unwrap();
        assert!(queued(&p).is_empty());
    }

    #[test]
    fn pending_roundtrip_and_processing_dropped() {
        let (_t, p) = paths();
        let rec = Pending {
            kind: "panic".into(),
            code: "E0000".into(),
            version: "12.0.2".into(),
            location: "krokiet\\src\\a.rs:1:1\nkind=error".into(),
            backtrace: "  0: krokiet::x\n---\nmore".into(),
        };
        write_pending(&p.pending(), "a", &rec).unwrap();
        let got = take_pending(&p, 0);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].kind, "panic");
        assert_eq!(got[0].location, "krokiet\\src\\a.rs:1:1 kind=error");
        // Simulate a crash while building: the .processing file stays; next run drops it.
        assert!(take_pending(&p, 0).is_empty());
        assert_eq!(fs::read_dir(p.pending()).unwrap().count(), 0);
    }

    #[test]
    fn handled_once_per_day() {
        let (_t, p) = paths();
        let r = rep("E0001");
        assert!(!handled_today(&p, &r));
        mark_handled(&p, &r);
        assert!(handled_today(&p, &r));
        assert!(!handled_today(&p, &rep("E0002")));
    }

    #[test]
    fn crash_files_capped() {
        let (_t, p) = paths();
        for i in 0..14 {
            fs::write(p.log_dir.join(format!("crash-20261224-0000{i:02}.txt")), "x").unwrap();
        }
        fs::write(p.log_dir.join("other.log"), "x").unwrap();
        prune_crash_files(&p.log_dir);
        assert_eq!(fs::read_dir(&p.log_dir).unwrap().count(), 11);
        assert!(!p.log_dir.join("crash-20261224-000000.txt").exists());
    }

    #[test]
    fn dates() {
        assert_eq!(day(0), "1970-01-01");
        assert_eq!(day(1_798_070_400), "2026-12-24");
        assert_eq!(stamp(1_798_070_400 + 3661), "20261224-010101");
    }
}
