//! Rotating file logger for programs that have none (阿梓喵圖): warnings and
//! errors only, 1 MB per file, 4 files kept, one file name per run (with the
//! process id) so several copies never overwrite each other.

use log::{Level, LevelFilter, Log, Metadata, Record};
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub const MAX_BYTES: u64 = 1024 * 1024;
pub const KEEP: usize = 4;

pub struct FileLogger {
    dir: PathBuf,
    prefix: String,
    state: Mutex<State>,
    also_stderr: bool,
    muted: Vec<String>,
}

struct State {
    file: Option<File>,
    written: u64,
    part: u32,
}

impl FileLogger {
    pub fn new(dir: &Path, prefix: &str, also_stderr: bool) -> FileLogger {
        let _ = fs::create_dir_all(dir);
        // The file is opened on the first warning: a run without any does not
        // push older, useful logs out of the four that are kept.
        FileLogger {
            dir: dir.to_path_buf(),
            prefix: prefix.to_string(),
            state: Mutex::new(State { file: None, written: 0, part: 0 }),
            also_stderr,
            muted: Vec::new(),
        }
    }

    /// Ignores records whose target starts with one of these module names
    /// (e.g. "wgpu_core"), like `env_logger`'s `filter_module(.., Off)`.
    pub fn muted(mut self, modules: &[&str]) -> FileLogger {
        self.muted = modules.iter().map(|m| m.to_string()).collect();
        self
    }

    /// Installs this logger as the global `log` logger.
    pub fn install(self) -> Result<(), log::SetLoggerError> {
        log::set_boxed_logger(Box::new(self))?;
        log::set_max_level(LevelFilter::Warn);
        Ok(())
    }

    fn is_muted(&self, target: &str) -> bool {
        self.muted.iter().any(|m| target == m || target.strip_prefix(m.as_str()).is_some_and(|r| r.starts_with("::")))
    }

    fn name(&self, part: u32) -> PathBuf {
        let stamp = crate::platform::local_stamp();
        let pid = std::process::id();
        if part == 0 {
            self.dir.join(format!("{}-{stamp}-{pid}.log", self.prefix))
        } else {
            self.dir.join(format!("{}-{stamp}-{pid}-{part}.log", self.prefix))
        }
    }

    fn open_next(&self, st: &mut State) {
        prune(&self.dir, &self.prefix, KEEP - 1);
        let path = self.name(st.part);
        st.file = OpenOptions::new().create(true).append(true).open(path).ok();
        st.written = 0;
        st.part += 1;
    }
}

/// Keeps the newest `keep` log files of this program.
pub fn prune(dir: &Path, prefix: &str, keep: usize) {
    let mut v: Vec<(std::time::SystemTime, PathBuf)> = fs::read_dir(dir)
        .map(|rd| {
            rd.flatten()
                .filter(|e| {
                    e.file_name().to_str().is_some_and(|n| n.starts_with(&format!("{prefix}-")) && n.ends_with(".log"))
                })
                .map(|e| (e.metadata().and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH), e.path()))
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    while v.len() > keep {
        let _ = fs::remove_file(v.remove(0).1);
    }
}

impl Log for FileLogger {
    fn enabled(&self, m: &Metadata) -> bool {
        m.level() <= Level::Warn && !self.is_muted(m.target())
    }

    fn log(&self, r: &Record) {
        if !self.enabled(r.metadata()) {
            return;
        }
        let line = format!(
            "{} [{}] {}: {}\r\n",
            crate::platform::local_stamp(),
            r.level(),
            r.target(),
            r.args()
        );
        if self.also_stderr {
            eprint!("{line}");
        }
        let Ok(mut st) = self.state.lock() else { return };
        if st.file.is_none() || st.written + line.len() as u64 > MAX_BYTES {
            self.open_next(&mut st);
        }
        if let Some(f) = st.file.as_mut() {
            if f.write_all(line.as_bytes()).is_ok() {
                st.written += line.len() as u64;
            }
        }
    }

    fn flush(&self) {
        if let Ok(mut st) = self.state.lock() {
            if let Some(f) = st.file.as_mut() {
                let _ = f.flush();
            }
        }
    }
}

/// Installs the logger as the global `log` logger.
pub fn init(dir: &Path, prefix: &str, also_stderr: bool) -> Result<(), log::SetLoggerError> {
    FileLogger::new(dir, prefix, also_stderr).install()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotates_and_keeps_four() {
        let t = tempfile::tempdir().unwrap();
        let l = FileLogger::new(t.path(), "AzuMeow", false);
        let big = "x".repeat(4000);
        for _ in 0..1500 {
            l.log(&Record::builder().level(Level::Error).target("t").args(format_args!("{big}")).build());
        }
        l.log(&Record::builder().level(Level::Info).target("t").args(format_args!("skip")).build());
        let files: Vec<_> = fs::read_dir(t.path()).unwrap().flatten().collect();
        assert!(files.len() <= KEEP, "{}", files.len());
        for f in files {
            assert!(f.metadata().unwrap().len() <= MAX_BYTES);
        }
    }

    fn count(dir: &Path) -> usize {
        fs::read_dir(dir).unwrap().count()
    }

    #[test]
    fn quiet_runs_do_not_push_out_older_logs() {
        let t = tempfile::tempdir().unwrap();
        let first = FileLogger::new(t.path(), "AzuMeow", false);
        first.log(&Record::builder().level(Level::Warn).target("oculante").args(format_args!("useful")).build());
        assert_eq!(count(t.path()), 1);
        for _ in 0..6 {
            let quiet = FileLogger::new(t.path(), "AzuMeow", false);
            quiet.log(&Record::builder().level(Level::Info).target("oculante").args(format_args!("info only")).build());
        }
        assert_eq!(count(t.path()), 1, "runs without warnings create no file");
        let text = fs::read_to_string(fs::read_dir(t.path()).unwrap().flatten().next().unwrap().path()).unwrap();
        assert!(text.contains("useful"));
    }

    #[test]
    fn muted_modules_are_skipped_but_similar_names_are_not() {
        let t = tempfile::tempdir().unwrap();
        let l = FileLogger::new(t.path(), "AzuMeow", false).muted(&["wgpu_core", "eframe"]);
        for target in ["wgpu_core", "wgpu_core::device", "eframe::native"] {
            l.log(&Record::builder().level(Level::Error).target(target).args(format_args!("noise")).build());
        }
        assert_eq!(count(t.path()), 0);
        l.log(&Record::builder().level(Level::Error).target("eframe_extra").args(format_args!("kept")).build());
        assert_eq!(count(t.path()), 1);
    }
}
