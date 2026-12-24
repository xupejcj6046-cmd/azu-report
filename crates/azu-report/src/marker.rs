//! Run markers: one file per run (`run-<pid>-<created>.marker`), created as
//! the first thing at start and removed at a normal exit. A marker whose
//! process is gone means the earlier run ended abnormally (crash, kill, power
//! loss). Several copies running at once never misjudge each other.

use crate::platform;
use crate::store::Pending;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct Marker {
    pub path: PathBuf,
    pub panicked: PathBuf,
    pub last: PathBuf,
    /// Written at a normal exit by a helper that cannot delete the marker
    /// reliably (mpv: `stop` may run before the detached `start` wrote it).
    /// A marker with this file next to it is a normal exit.
    pub stopped: PathBuf,
}

impl Marker {
    pub fn for_run(run_dir: &Path, pid: u32, created: u64) -> Marker {
        let stem = format!("run-{pid}-{created}");
        Marker {
            path: run_dir.join(format!("{stem}.marker")),
            panicked: run_dir.join(format!("{stem}.panicked")),
            last: run_dir.join(format!("{stem}.last")),
            stopped: run_dir.join(format!("{stem}.stopped")),
        }
    }

    pub fn files(&self) -> Vec<PathBuf> {
        vec![self.path.clone(), self.panicked.clone(), self.last.clone(), self.stopped.clone()]
    }

    pub fn remove(&self) {
        for f in self.files() {
            let _ = fs::remove_file(f);
        }
    }
}

/// Creates this run's marker.
pub fn create(run_dir: &Path, version: &str) -> Marker {
    let _ = fs::create_dir_all(run_dir);
    let m = Marker::for_run(run_dir, std::process::id(), platform::current_created());
    let _ = fs::write(&m.path, format!("version={version}\n"));
    m
}

fn parse_name(name: &str) -> Option<(u32, u64)> {
    let rest = name.strip_prefix("run-")?.strip_suffix(".marker")?;
    let (pid, created) = rest.split_once('-')?;
    Some((pid.parse().ok()?, created.parse().ok()?))
}

/// Looks at markers of earlier runs. A marker whose process is gone becomes an
/// `abnormal_exit` record, unless that run already wrote a panic record.
/// `alive` is `platform::is_alive` (swappable in tests).
pub fn scan(run_dir: &Path, own: &Marker, current_version: &str, alive: impl Fn(u32, u64) -> bool) -> Vec<Pending> {
    let mut out = Vec::new();
    let Ok(rd) = fs::read_dir(run_dir) else { return out };
    for e in rd.flatten() {
        let path = e.path();
        if path == own.path {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()).map(str::to_string) else { continue };
        if !name.ends_with(".marker") {
            // Leftover .panicked/.last without a marker: remove once its run is over.
            if let Some(stem) = name.rsplit_once('.').map(|x| x.0) {
                let marker = run_dir.join(format!("{stem}.marker"));
                if !marker.exists() && !own.files().contains(&path) {
                    if let Some((pid, created)) = parse_name(&format!("{stem}.marker")) {
                        if !alive(pid, created) {
                            let _ = fs::remove_file(&path);
                        }
                    } else {
                        let _ = fs::remove_file(&path);
                    }
                }
            }
            continue;
        }
        let Some((pid, created)) = parse_name(&name) else {
            let _ = fs::remove_file(&path);
            continue;
        };
        if alive(pid, created) {
            continue;
        }
        let m = Marker::for_run(run_dir, pid, created);
        let panicked = m.panicked.exists();
        if !panicked && !m.stopped.exists() {
            let version = fs::read_to_string(&m.path)
                .ok()
                .and_then(|s| s.lines().find_map(|l| l.strip_prefix("version=").map(str::to_string)))
                .filter(|v| crate::schema::schema().valid_version(v))
                .unwrap_or_else(|| current_version.to_string());
            let location = fs::read_to_string(&m.last).unwrap_or_default().lines().next().unwrap_or("").to_string();
            out.push(Pending {
                kind: "abnormal_exit".into(),
                code: "E0000".into(),
                version,
                location,
                backtrace: String::new(),
            });
        }
        m.remove();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dead_marker_is_abnormal_exit_live_one_is_not() {
        let t = tempfile::tempdir().unwrap();
        let own = create(t.path(), "1.0.0");
        let dead = Marker::for_run(t.path(), 111, 5);
        fs::write(&dead.path, "version=0.9.0\n").unwrap();
        fs::write(&dead.last, "krokiet\\src\\a.rs:3:1\n").unwrap();
        let live = Marker::for_run(t.path(), 222, 6);
        fs::write(&live.path, "version=1.0.0\n").unwrap();
        let got = scan(t.path(), &own, "1.0.0", |pid, _| pid == 222);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].kind, "abnormal_exit");
        assert_eq!(got[0].version, "0.9.0");
        assert_eq!(got[0].location, "krokiet\\src\\a.rs:3:1");
        assert!(!dead.path.exists() && !dead.last.exists());
        assert!(live.path.exists());
        assert!(own.path.exists());
    }

    #[test]
    fn stopped_tombstone_means_normal_exit_in_either_order() {
        let t = tempfile::tempdir().unwrap();
        let own = create(t.path(), "1.0.0");
        // stop ran first, then the late start wrote the marker
        let a = Marker::for_run(t.path(), 111, 5);
        fs::write(&a.stopped, "").unwrap();
        fs::write(&a.path, "version=1.0.0\n").unwrap();
        // tombstone alone (start never wrote a marker)
        let b = Marker::for_run(t.path(), 222, 6);
        fs::write(&b.stopped, "").unwrap();
        assert!(scan(t.path(), &own, "1.0.0", |_, _| false).is_empty());
        assert!(!a.path.exists() && !a.stopped.exists());
        assert!(!b.stopped.exists());
        // while the process still runs, the tombstone stays
        let c = Marker::for_run(t.path(), 333, 7);
        fs::write(&c.stopped, "").unwrap();
        assert!(scan(t.path(), &own, "1.0.0", |pid, _| pid == 333).is_empty());
        assert!(c.stopped.exists());
    }

    #[test]
    fn panicked_run_not_counted_twice() {
        let t = tempfile::tempdir().unwrap();
        let own = create(t.path(), "1.0.0");
        let dead = Marker::for_run(t.path(), 111, 5);
        fs::write(&dead.path, "version=1.0.0\n").unwrap();
        fs::write(&dead.panicked, "1").unwrap();
        assert!(scan(t.path(), &own, "1.0.0", |_, _| false).is_empty());
        assert!(!dead.panicked.exists());
    }

    #[test]
    fn corrupt_markers() {
        let t = tempfile::tempdir().unwrap();
        let own = create(t.path(), "1.0.0");
        fs::write(t.path().join("run-abc.marker"), "x").unwrap();
        let bad = Marker::for_run(t.path(), 333, 7);
        fs::write(&bad.path, [0xffu8, 0xfe, 0x00, 0x41]).unwrap();
        let got = scan(t.path(), &own, "1.2.3", |_, _| false);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].version, "1.2.3");
        assert!(!t.path().join("run-abc.marker").exists());
    }

    #[test]
    fn real_process_check() {
        let t = tempfile::tempdir().unwrap();
        let own = create(t.path(), "1.0.0");
        // Our own process is alive with its real start time, and not with another.
        let created = platform::current_created();
        #[cfg(windows)]
        {
            assert!(platform::is_alive(std::process::id(), created));
            assert!(!platform::is_alive(std::process::id(), created + 1));
            assert!(!platform::is_alive(0xFFFF_FFF0, 1));
        }
        let _ = own;
    }
}
