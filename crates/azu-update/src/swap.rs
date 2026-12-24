//! Swapping files next to the program, with a journal so a crash or a power cut at
//! any step is finished or undone on the next start.
//!
//! Steps: staged (downloaded and verified) → backed_up (every file that will be
//! replaced is copied to `backup/`) → swapping → swapped (new files in place, the
//! new version is started) → confirmed (the new version said it started). Anything
//! short of confirmed is put back from `backup/` (rolled_back). The backup is
//! deleted only after confirmed.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::manifest::{safe_name, WORK_DIR};

/// Starts of the new version that may end without "started" before it is put back.
pub const MAX_UNCONFIRMED_STARTS: u32 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Staged,
    BackedUp,
    Swapping,
    Swapped,
    Confirmed,
    /// Putting the old files back; only finishing that is allowed from here.
    RollingBack,
    RolledBack,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Journal {
    pub app: String,
    pub from: String,
    pub to: String,
    pub state: State,
    /// Relative names, as in the update list.
    pub files: Vec<String>,
    /// SHA-256 of each new file, from the signed list: checked again right before
    /// the swap and before an installer runs.
    #[serde(default)]
    pub sha256: Vec<String>,
    /// Whether each file was there before (otherwise a roll back removes it).
    #[serde(default)]
    pub existed: Vec<bool>,
    /// Starts of the new version without "started".
    #[serde(default)]
    pub launches: u32,
    /// The helper process that is swapping, while it runs.
    #[serde(default)]
    pub helper_pid: u32,
    /// When that process started (Windows FILETIME), so a reused PID is not taken
    /// for the helper. 0 = unknown.
    #[serde(default)]
    pub helper_started: u64,
    /// Why it was put back: `locked:<name>`, `start`, `power`, `crash`.
    #[serde(default)]
    pub reason: String,
}

#[derive(Debug, Clone)]
pub struct Layout {
    pub base: PathBuf,
    pub work: PathBuf,
}

impl Layout {
    pub fn new(base: &Path) -> Self {
        Layout { base: base.to_path_buf(), work: base.join(WORK_DIR) }
    }
    fn rel(root: &Path, name: &str) -> PathBuf {
        name.split('/').fold(root.to_path_buf(), |p, part| p.join(part))
    }
    pub fn target(&self, name: &str) -> PathBuf {
        Self::rel(&self.base, name)
    }
    pub fn staged(&self, name: &str) -> PathBuf {
        Self::rel(&self.work.join("staged"), name)
    }
    pub fn backup(&self, name: &str) -> PathBuf {
        Self::rel(&self.work.join("backup"), name)
    }
    pub fn helper_dir(&self) -> PathBuf {
        self.work.join("helper")
    }
    pub fn trash(&self) -> PathBuf {
        self.work.join("trash")
    }
    pub fn journal(&self) -> PathBuf {
        self.work.join("journal.json")
    }
}

/// The journal: `Ok(None)` when there is none; `Err` when it is there but cannot
/// be read or makes no sense (then nothing may be cleaned up: the backup may be
/// the only copy of the old version).
/// The journal file is there but cannot be trusted.
#[derive(Debug, PartialEq, Eq)]
pub struct BadJournal;

pub fn load_journal(l: &Layout) -> Result<Option<Journal>, BadJournal> {
    let bytes = match fs::read(l.journal()) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(BadJournal),
    };
    let j: Journal = serde_json::from_slice(&bytes).map_err(|_| BadJournal)?;
    let sane = !j.files.is_empty()
        && j.files.iter().all(|n| safe_name(n))
        && (j.existed.is_empty() || j.existed.len() == j.files.len())
        && (j.sha256.is_empty() || j.sha256.len() == j.files.len());
    if sane {
        Ok(Some(j))
    } else {
        Err(BadJournal)
    }
}

pub fn read_journal(l: &Layout) -> Option<Journal> {
    load_journal(l).ok().flatten()
}

fn file_sha256(path: &Path) -> Option<String> {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    let mut f = fs::File::open(path).ok()?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 16];
    loop {
        let n = f.read(&mut buf).ok()?;
        if n == 0 {
            return Some(crate::sign::hex(&h.finalize()));
        }
        h.update(&buf[..n]);
    }
}

/// Every staged file is still the one the signed list describes. Returns the
/// first name that is not.
pub fn verify_staged(l: &Layout, j: &Journal) -> Result<(), String> {
    for (i, name) in j.files.iter().enumerate() {
        let want = j.sha256.get(i).ok_or_else(|| name.clone())?;
        if file_sha256(&l.staged(name)).as_ref() != Some(want) {
            return Err(name.clone());
        }
    }
    Ok(())
}

/// Opens the lock file for this process alone (other openers fail until it is
/// dropped): only one download or update at a time.
pub fn open_lock(l: &Layout) -> std::io::Result<fs::File> {
    let mut o = fs::OpenOptions::new();
    o.create(true).write(true).truncate(false);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        o.share_mode(0);
    }
    o.open(l.work.join("lock"))
}

/// Another process (another window of the program) holds the lock right now.
fn lock_held(l: &Layout) -> bool {
    l.work.join("lock").is_file() && open_lock(l).is_err()
}

/// Written to a side file, flushed to disk, then renamed over the old one.
pub fn write_journal(l: &Layout, j: &Journal) -> std::io::Result<()> {
    fs::create_dir_all(&l.work)?;
    let tmp = l.work.join("journal.tmp");
    {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(&serde_json::to_vec_pretty(j).map_err(std::io::Error::other)?)?;
        f.sync_all()?;
    }
    fs::rename(&tmp, l.journal())
}

fn copy_synced(from: &Path, to: &Path) -> std::io::Result<()> {
    if let Some(dir) = to.parent() {
        fs::create_dir_all(dir)?;
    }
    fs::copy(from, to)?;
    fs::OpenOptions::new().write(true).open(to)?.sync_all()
}

/// Puts `backup` in place of `target` without a moment where `target` is half
/// written: copy next to it, flush, then rename over it. A running exe cannot be
/// replaced, only renamed, so it is first moved into `trash`.
fn restore_file(l: &Layout, backup: &Path, target: &Path, running: bool, n: usize) -> std::io::Result<()> {
    let mut tmp = target.as_os_str().to_owned();
    tmp.push(".azu-restore");
    let tmp = PathBuf::from(tmp);
    copy_synced(backup, &tmp)?;
    if running {
        fs::create_dir_all(l.trash())?;
        fs::rename(target, l.trash().join(format!("{}.{}", n, std::process::id())))?;
    }
    fs::rename(&tmp, target)
}

/// Copies every file that will be replaced to `backup/`. Nothing next to the
/// program has changed yet.
pub fn back_up(l: &Layout, j: &mut Journal) -> std::io::Result<()> {
    j.existed.clear();
    for name in &j.files {
        let target = l.target(name);
        let exists = target.is_file();
        if exists {
            copy_synced(&target, &l.backup(name))?;
        }
        j.existed.push(exists);
    }
    j.state = State::BackedUp;
    write_journal(l, j)
}

/// The helper could not be started after `back_up`: nothing next to the program
/// changed, so the update goes back to "downloaded" (a new download may replace it).
pub fn undo_back_up(l: &Layout, j: &mut Journal) -> std::io::Result<()> {
    j.state = State::Staged;
    j.existed.clear();
    write_journal(l, j)
}

/// Puts the staged files in place. Stops at the first file that cannot be moved
/// (locked, read-only) and returns its name; the caller then rolls back.
pub fn swap_in(l: &Layout, j: &mut Journal) -> Result<(), String> {
    j.state = State::Swapping;
    write_journal(l, j).map_err(|_| String::from("journal"))?;
    for name in &j.files {
        let target = l.target(name);
        if let Some(dir) = target.parent() {
            fs::create_dir_all(dir).map_err(|_| name.clone())?;
        }
        fs::rename(l.staged(name), &target).map_err(|_| name.clone())?;
    }
    j.state = State::Swapped;
    j.launches = 0;
    write_journal(l, j).map_err(|_| String::from("journal"))
}

fn same_content(a: &Path, b: &Path) -> bool {
    use std::io::Read;
    let (Ok(ma), Ok(mb)) = (fs::metadata(a), fs::metadata(b)) else { return false };
    if ma.len() != mb.len() {
        return false;
    }
    let (Ok(mut fa), Ok(mut fb)) = (fs::File::open(a), fs::File::open(b)) else { return false };
    let (mut ba, mut bb) = (vec![0u8; 1 << 16], vec![0u8; 1 << 16]);
    loop {
        let (Ok(na), Ok(nb)) = (fa.read(&mut ba), fb.read(&mut bb)) else { return false };
        if na != nb || ba[..na] != bb[..nb] {
            return false;
        }
        if na == 0 {
            return true;
        }
    }
}

/// Puts every file back as it was. A file that is the running program is first
/// moved aside (Windows allows renaming a running exe, not overwriting it).
/// Returns whether the running program was replaced (it should restart).
pub fn roll_back(l: &Layout, j: &mut Journal, running: Option<&Path>, reason: &str) -> std::io::Result<bool> {
    // Every old file must have its copy before anything is touched; otherwise
    // keep the journal and say so instead of claiming the old version is back.
    for (i, name) in j.files.iter().enumerate() {
        if j.existed.get(i).copied().unwrap_or(true) && !l.backup(name).is_file() {
            return Err(std::io::Error::new(std::io::ErrorKind::NotFound, format!("backup of {name}")));
        }
    }
    // From here a stop half way is finished on the next start, never confirmed.
    j.state = State::RollingBack;
    j.reason = reason.to_string();
    write_journal(l, j)?;
    let running = running.and_then(|p| fs::canonicalize(p).ok());
    let mut replaced_running = false;
    for (i, name) in j.files.iter().enumerate() {
        let target = l.target(name);
        let existed = j.existed.get(i).copied().unwrap_or(true);
        let is_running = running.is_some() && fs::canonicalize(&target).ok() == running;
        if existed {
            let backup = l.backup(name);
            // A file the swap never reached (or an earlier roll back already put
            // back) is left alone: it may be open in another program.
            if is_running || !same_content(&backup, &target) {
                restore_file(l, &backup, &target, is_running, i)?;
                replaced_running |= is_running;
            }
        } else if target.is_file() {
            fs::remove_file(&target)?;
        }
    }
    j.state = State::RolledBack;
    write_journal(l, j)?;
    Ok(replaced_running)
}

/// Removes the work folder; what is still in use (the helper exe) stays for next time.
pub fn clean_up(l: &Layout) {
    if fs::remove_dir_all(&l.work).is_err() {
        for sub in ["staged", "backup", "trash", "journal.json", "journal.tmp", "lock"] {
            let p = l.work.join(sub);
            let _ = if p.is_dir() { fs::remove_dir_all(&p) } else { fs::remove_file(&p) };
        }
    }
}

/// What a start of the program found.
#[derive(Debug, PartialEq, Eq)]
pub enum Found {
    Nothing,
    /// The new version is on trial: call `confirm_started` once its window is up.
    Trial,
    /// An update is being applied by its helper right now.
    Busy,
    /// The update was put back; tell the user once.
    RolledBack { to: String, reason: String },
    /// The update was put back and the running exe was one of the files: start it
    /// again and quit.
    Restart { to: String, reason: String },
}

/// Called early on every start. `helper_alive(pid, started)` says whether the
/// journal's helper process is still running (same PID and same start time).
pub fn on_start(l: &Layout, current_version: &str, running: Option<&Path>, helper_alive: impl Fn(u32, u64) -> bool) -> Found {
    // Another window is downloading or about to install: leave everything to it.
    if lock_held(l) {
        return Found::Busy;
    }
    let mut j = match load_journal(l) {
        Ok(Some(j)) => j,
        Ok(None) => {
            if l.work.exists() {
                clean_up(l);
            }
            return Found::Nothing;
        }
        // There but unreadable (an antivirus holding it, a broken disk): keep the
        // backup, try again next start.
        Err(BadJournal) => return Found::Busy,
    };
    if j.helper_pid != 0
        && helper_alive(j.helper_pid, j.helper_started)
        && matches!(j.state, State::BackedUp | State::Swapping | State::RollingBack)
    {
        return Found::Busy;
    }
    let undo = |j: &mut Journal, reason: &str| -> Found {
        match roll_back(l, j, running, reason) {
            Ok(true) => Found::Restart { to: j.to.clone(), reason: reason.into() },
            Ok(false) => {
                clean_up(l);
                Found::RolledBack { to: j.to.clone(), reason: reason.into() }
            }
            // Could not put it back now (a file in use): keep the journal and try next start.
            Err(_) => Found::Busy,
        }
    };
    match j.state {
        State::Staged | State::BackedUp | State::Confirmed => {
            clean_up(l);
            Found::Nothing
        }
        State::Swapping => undo(&mut j, "power"),
        State::RollingBack => {
            let reason = j.reason.clone();
            undo(&mut j, &reason)
        }
        State::Swapped => {
            if current_version != j.to {
                return undo(&mut j, "power");
            }
            j.launches += 1;
            if j.launches > MAX_UNCONFIRMED_STARTS {
                return undo(&mut j, "crash");
            }
            if write_journal(l, &j).is_err() {
                return Found::Busy;
            }
            Found::Trial
        }
        State::RolledBack => {
            clean_up(l);
            Found::RolledBack { to: j.to, reason: j.reason }
        }
    }
}

/// The new version is up: the helper stops watching, the backup can go.
pub fn confirm(l: &Layout, current_version: &str) -> bool {
    let Some(mut j) = read_journal(l) else { return false };
    if j.state != State::Swapped || j.to != current_version {
        return false;
    }
    j.state = State::Confirmed;
    write_journal(l, &j).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup(files: &[(&str, Option<&str>, &str)]) -> (tempfile::TempDir, Layout, Journal) {
        // (name, old content or none, new content)
        let dir = tempfile::tempdir().unwrap();
        let l = Layout::new(dir.path());
        for (name, old, new) in files {
            if let Some(old) = old {
                let t = l.target(name);
                fs::create_dir_all(t.parent().unwrap()).unwrap();
                fs::write(t, old).unwrap();
            }
            let s = l.staged(name);
            fs::create_dir_all(s.parent().unwrap()).unwrap();
            fs::write(s, new).unwrap();
        }
        let j = Journal {
            app: "Demo".into(),
            from: "1.0".into(),
            to: "1.1".into(),
            state: State::Staged,
            files: files.iter().map(|f| f.0.to_string()).collect(),
            sha256: vec![],
            existed: vec![],
            launches: 0,
            helper_pid: 0,
            helper_started: 0,
            reason: String::new(),
        };
        write_journal(&l, &j).unwrap();
        (dir, l, j)
    }

    fn read(l: &Layout, name: &str) -> Option<String> {
        fs::read_to_string(l.target(name)).ok()
    }

    const NOBODY: fn(u32, u64) -> bool = |_, _| false;

    #[test]
    fn a_helper_that_did_not_start_leaves_the_update_downloaded() {
        let (_d, l, mut j) = setup(&[("app.exe", Some("old"), "new")]);
        back_up(&l, &mut j).unwrap();
        assert_eq!(load_journal(&l).unwrap().unwrap().state, State::BackedUp);
        undo_back_up(&l, &mut j).unwrap();
        let j = load_journal(&l).unwrap().unwrap();
        assert_eq!(j.state, State::Staged);
        assert!(j.existed.is_empty());
        assert_eq!(read(&l, "app.exe").as_deref(), Some("old"));
        // a new start finds nothing to finish or undo
        assert_eq!(on_start(&l, "1.0", None, NOBODY), Found::Nothing);
    }

    #[test]
    fn a_full_update_then_confirm_then_clean() {
        let (_d, l, mut j) = setup(&[("app.exe", Some("old"), "new"), ("data/x.lua", None, "lua")]);
        back_up(&l, &mut j).unwrap();
        assert_eq!(fs::read_to_string(l.backup("app.exe")).unwrap(), "old");
        swap_in(&l, &mut j).unwrap();
        assert_eq!(read(&l, "app.exe").as_deref(), Some("new"));
        assert_eq!(read(&l, "data/x.lua").as_deref(), Some("lua"));
        // The new version starts: on trial until it says it is up.
        assert_eq!(on_start(&l, "1.1", None, NOBODY), Found::Trial);
        assert!(confirm(&l, "1.1"));
        assert_eq!(on_start(&l, "1.1", None, NOBODY), Found::Nothing);
        assert!(!l.work.exists(), "backup and journal are gone");
        assert_eq!(read(&l, "app.exe").as_deref(), Some("new"));
    }

    #[test]
    fn a_new_version_that_never_starts_is_put_back() {
        let (_d, l, mut j) = setup(&[("app.exe", Some("old"), "new"), ("data/x.lua", None, "lua")]);
        back_up(&l, &mut j).unwrap();
        swap_in(&l, &mut j).unwrap();
        for _ in 0..MAX_UNCONFIRMED_STARTS {
            assert_eq!(on_start(&l, "1.1", None, NOBODY), Found::Trial);
        }
        assert_eq!(on_start(&l, "1.1", None, NOBODY), Found::RolledBack { to: "1.1".into(), reason: "crash".into() });
        assert_eq!(read(&l, "app.exe").as_deref(), Some("old"));
        assert_eq!(read(&l, "data/x.lua"), None, "a file that was not there before is removed");
    }

    #[test]
    fn power_cut_in_the_middle_of_the_swap_is_undone() {
        let (_d, l, mut j) = setup(&[("a.exe", Some("old a"), "new a"), ("b.dll", Some("old b"), "new b")]);
        back_up(&l, &mut j).unwrap();
        // Only the first file moved, then the power went.
        j.state = State::Swapping;
        write_journal(&l, &j).unwrap();
        fs::rename(l.staged("a.exe"), l.target("a.exe")).unwrap();
        assert!(matches!(on_start(&l, "1.0", None, NOBODY), Found::RolledBack { reason, .. } if reason == "power"));
        assert_eq!(read(&l, "a.exe").as_deref(), Some("old a"));
        assert_eq!(read(&l, "b.dll").as_deref(), Some("old b"));
    }

    #[test]
    fn power_cut_before_the_swap_changes_nothing() {
        let (_d, l, mut j) = setup(&[("a.exe", Some("old"), "new")]);
        back_up(&l, &mut j).unwrap();
        assert_eq!(on_start(&l, "1.0", None, NOBODY), Found::Nothing);
        assert_eq!(read(&l, "a.exe").as_deref(), Some("old"));
        assert!(!l.work.exists());
    }

    #[test]
    fn a_running_helper_is_left_alone() {
        let (_d, l, mut j) = setup(&[("a.exe", Some("old"), "new")]);
        j.helper_pid = 4242;
        j.helper_started = 77;
        back_up(&l, &mut j).unwrap();
        assert_eq!(on_start(&l, "1.0", None, |pid, t| pid == 4242 && t == 77), Found::Busy);
        assert!(l.staged("a.exe").is_file(), "the helper still needs its files");
    }

    #[test]
    fn a_download_held_by_another_window_is_left_alone() {
        let (_d, l, _j) = setup(&[("a.exe", Some("old"), "new")]);
        let lock = open_lock(&l).unwrap();
        assert_eq!(on_start(&l, "1.0", None, NOBODY), Found::Busy);
        assert!(l.staged("a.exe").is_file(), "the other window still needs its download");
        drop(lock);
        assert_eq!(on_start(&l, "1.0", None, NOBODY), Found::Nothing);
        assert!(!l.work.exists());
    }

    #[test]
    fn a_locked_file_stops_the_swap_and_everything_is_put_back() {
        let (_d, l, mut j) = setup(&[("a.exe", Some("old a"), "new a"), ("b.dll", Some("old b"), "new b")]);
        back_up(&l, &mut j).unwrap();
        // b.dll's staged copy is missing, as if the move failed.
        fs::remove_file(l.staged("b.dll")).unwrap();
        let failed = swap_in(&l, &mut j).unwrap_err();
        assert_eq!(failed, "b.dll");
        roll_back(&l, &mut j, None, &format!("locked:{failed}")).unwrap();
        assert_eq!(read(&l, "a.exe").as_deref(), Some("old a"));
        assert_eq!(read(&l, "b.dll").as_deref(), Some("old b"));
        assert!(matches!(on_start(&l, "1.0", None, NOBODY), Found::RolledBack { reason, .. } if reason == "locked:b.dll"));
    }

    #[test]
    fn roll_back_leaves_untouched_files_alone() {
        let (_d, l, mut j) = setup(&[("a.exe", Some("old a"), "new a"), ("b.dll", Some("old b"), "new b")]);
        back_up(&l, &mut j).unwrap();
        // Only a.exe was swapped; b.dll is untouched and kept read-only, as if
        // another program held it: roll back must not need to write it.
        fs::rename(l.staged("a.exe"), l.target("a.exe")).unwrap();
        let mut perm = fs::metadata(l.target("b.dll")).unwrap().permissions();
        perm.set_readonly(true);
        fs::set_permissions(l.target("b.dll"), perm.clone()).unwrap();
        roll_back(&l, &mut j, None, "locked:b.dll").unwrap();
        assert_eq!(read(&l, "a.exe").as_deref(), Some("old a"));
        assert_eq!(read(&l, "b.dll").as_deref(), Some("old b"));
        #[allow(clippy::permissions_set_readonly_false)]
        perm.set_readonly(false);
        fs::set_permissions(l.target("b.dll"), perm).unwrap();
    }

    #[test]
    fn rolling_back_the_running_exe_moves_it_aside_and_asks_for_a_restart() {
        let (_d, l, mut j) = setup(&[("app.exe", Some("old"), "new")]);
        back_up(&l, &mut j).unwrap();
        swap_in(&l, &mut j).unwrap();
        let running = l.target("app.exe");
        j.launches = MAX_UNCONFIRMED_STARTS;
        write_journal(&l, &j).unwrap();
        assert!(matches!(on_start(&l, "1.1", Some(&running), NOBODY), Found::Restart { .. }));
        assert_eq!(read(&l, "app.exe").as_deref(), Some("old"));
        // The next start (old version) tells the user and cleans up.
        assert!(matches!(on_start(&l, "1.0", Some(&running), NOBODY), Found::RolledBack { .. }));
        assert!(!l.work.exists());
    }

    #[test]
    fn confirm_only_for_the_version_on_trial() {
        let (_d, l, mut j) = setup(&[("app.exe", Some("old"), "new")]);
        back_up(&l, &mut j).unwrap();
        assert!(!confirm(&l, "1.1"), "not swapped yet");
        swap_in(&l, &mut j).unwrap();
        assert!(!confirm(&l, "1.0"));
        assert!(confirm(&l, "1.1"));
    }

    #[test]
    fn leftovers_without_a_journal_are_removed() {
        let dir = tempfile::tempdir().unwrap();
        let l = Layout::new(dir.path());
        fs::create_dir_all(l.work.join("staged")).unwrap();
        assert_eq!(on_start(&l, "1.0", None, NOBODY), Found::Nothing);
        assert!(!l.work.exists());
    }

    #[test]
    fn a_broken_or_strange_journal_keeps_the_backup() {
        let (_d, l, mut j) = setup(&[("a.exe", Some("old"), "new")]);
        back_up(&l, &mut j).unwrap();
        fs::write(l.journal(), b"not json").unwrap();
        assert_eq!(on_start(&l, "1.0", None, NOBODY), Found::Busy);
        assert!(l.backup("a.exe").is_file());
        // A name that leaves the folder is never trusted from the journal either.
        j.files = vec!["../evil.dll".into()];
        write_journal(&l, &j).unwrap();
        assert_eq!(on_start(&l, "1.0", None, NOBODY), Found::Busy);
        assert!(l.backup("a.exe").is_file());
    }

    #[test]
    fn a_missing_backup_is_not_called_rolled_back() {
        let (_d, l, mut j) = setup(&[("a.exe", Some("old a"), "new a"), ("b.dll", Some("old b"), "new b")]);
        back_up(&l, &mut j).unwrap();
        swap_in(&l, &mut j).unwrap();
        fs::remove_file(l.backup("b.dll")).unwrap();
        assert!(roll_back(&l, &mut j, None, "start").is_err());
        assert_eq!(read(&l, "a.exe").as_deref(), Some("new a"), "nothing was touched");
        assert_eq!(read_journal(&l).unwrap().state, State::Swapped);
    }

    #[test]
    fn a_roll_back_stopped_half_way_is_finished_and_never_confirmed() {
        let (_d, l, mut j) = setup(&[("a.exe", Some("old a"), "new a"), ("b.dll", Some("old b"), "new b")]);
        back_up(&l, &mut j).unwrap();
        swap_in(&l, &mut j).unwrap();
        // The roll back wrote its state, put a.exe back, then the power went.
        j.state = State::RollingBack;
        j.reason = "start".into();
        write_journal(&l, &j).unwrap();
        fs::copy(l.backup("a.exe"), l.target("a.exe")).unwrap();
        assert!(!confirm(&l, "1.1"), "a half rolled back update is never confirmed");
        assert!(matches!(on_start(&l, "1.1", None, NOBODY), Found::RolledBack { reason, .. } if reason == "start"));
        assert_eq!(read(&l, "b.dll").as_deref(), Some("old b"));
        assert!(!l.target("a.exe.azu-restore").exists());
    }

    #[test]
    fn a_changed_staged_file_is_caught_before_the_swap() {
        let (_d, l, mut j) = setup(&[("a.exe", Some("old"), "new")]);
        j.sha256 = vec![file_sha256(&l.staged("a.exe")).unwrap()];
        assert_eq!(verify_staged(&l, &j), Ok(()));
        fs::write(l.staged("a.exe"), "evil").unwrap();
        assert_eq!(verify_staged(&l, &j), Err("a.exe".into()));
        j.sha256.clear();
        assert!(verify_staged(&l, &j).is_err(), "no hashes: nothing is trusted");
    }
}
