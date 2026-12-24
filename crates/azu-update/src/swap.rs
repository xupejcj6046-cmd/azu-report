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

use crate::manifest::WORK_DIR;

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
    /// Whether each file was there before (otherwise a roll back removes it).
    #[serde(default)]
    pub existed: Vec<bool>,
    /// Starts of the new version without "started".
    #[serde(default)]
    pub launches: u32,
    /// The helper process that is swapping, while it runs.
    #[serde(default)]
    pub helper_pid: u32,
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

pub fn read_journal(l: &Layout) -> Option<Journal> {
    serde_json::from_slice(&fs::read(l.journal()).ok()?).ok()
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
    let running = running.and_then(|p| fs::canonicalize(p).ok());
    let mut replaced_running = false;
    for (i, name) in j.files.iter().enumerate() {
        let target = l.target(name);
        let existed = j.existed.get(i).copied().unwrap_or(true);
        let is_running = running.is_some() && fs::canonicalize(&target).ok() == running;
        if is_running {
            fs::create_dir_all(l.trash())?;
            let aside = l.trash().join(format!("{}.{}", i, std::process::id()));
            fs::rename(&target, aside)?;
            replaced_running = true;
        }
        if existed {
            let backup = l.backup(name);
            // A file the swap never reached (or an earlier roll back already put
            // back) is left alone: it may be open in another program.
            if backup.is_file() && (is_running || !same_content(&backup, &target)) {
                copy_synced(&backup, &target)?;
            }
        } else if target.is_file() {
            fs::remove_file(&target)?;
        }
    }
    j.state = State::RolledBack;
    j.reason = reason.to_string();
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

/// Called early on every start. `helper_alive` says whether the journal's helper
/// process is still running.
pub fn on_start(l: &Layout, current_version: &str, running: Option<&Path>, helper_alive: impl Fn(u32) -> bool) -> Found {
    let Some(mut j) = read_journal(l) else {
        if l.work.exists() {
            clean_up(l);
        }
        return Found::Nothing;
    };
    if j.helper_pid != 0 && helper_alive(j.helper_pid) && matches!(j.state, State::BackedUp | State::Swapping) {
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
            existed: vec![],
            launches: 0,
            helper_pid: 0,
            reason: String::new(),
        };
        write_journal(&l, &j).unwrap();
        (dir, l, j)
    }

    fn read(l: &Layout, name: &str) -> Option<String> {
        fs::read_to_string(l.target(name)).ok()
    }

    const NOBODY: fn(u32) -> bool = |_| false;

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
        back_up(&l, &mut j).unwrap();
        assert_eq!(on_start(&l, "1.0", None, |pid| pid == 4242), Found::Busy);
        assert!(l.staged("a.exe").is_file(), "the helper still needs its files");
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
        fs::write(l.work.join("journal.json"), b"not json").unwrap();
        assert_eq!(on_start(&l, "1.0", None, NOBODY), Found::Nothing);
        assert!(!l.work.exists());
    }
}
