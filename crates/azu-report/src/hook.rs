//! Panic hook. It only appends to local files: no network, no locks of our
//! own, nothing that could fail in an interesting way. Upload happens on the
//! next start.

use crate::platform;
use crate::store::{self, Pending};
use std::fs;
use std::io::Write;
use std::panic::PanicHookInfo;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};

pub(crate) struct HookCtx {
    pub app: String,
    pub display_name: String,
    pub version: String,
    pub pending_dir: PathBuf,
    pub log_dir: PathBuf,
    pub panicked_flag: PathBuf,
    /// Extra "this panic is expected" check for code that cannot depend on us.
    pub ignore: Option<fn() -> bool>,
    pub expected_crates: &'static [&'static str],
    pub ignore_anywhere: Option<fn() -> bool>,
}

static COUNT: AtomicU32 = AtomicU32::new(0);
/// `catch_expected` calls running on any thread.
static EXPECTED_ANYWHERE: AtomicU32 = AtomicU32::new(0);

thread_local! {
    static EXPECTED: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// Runs `f` under `catch_unwind`, telling the hook that a panic inside is
/// expected (e.g. a decoder choking on a corrupt file): it is neither counted
/// as a crash nor reported. The previous hook (logging) still runs.
pub fn catch_expected<F: FnOnce() -> R + std::panic::UnwindSafe, R>(f: F) -> std::thread::Result<R> {
    EXPECTED.with(|c| c.set(c.get() + 1));
    EXPECTED_ANYWHERE.fetch_add(1, Ordering::SeqCst);
    let r = std::panic::catch_unwind(f);
    EXPECTED_ANYWHERE.fetch_sub(1, Ordering::SeqCst);
    EXPECTED.with(|c| c.set(c.get().saturating_sub(1)));
    r
}

pub(crate) fn expected_now(ignore: Option<fn() -> bool>) -> bool {
    EXPECTED.with(|c| c.get() > 0) || ignore.is_some_and(|f| f())
}

/// True when `file` (a panic location) lies in the source of one of `crates`:
/// a path segment `<name>-<version>` (registry or git checkout), with `-` and
/// `_` treated alike.
pub(crate) fn in_crates(file: &str, crates: &[&str]) -> bool {
    file.split(['/', '\\']).any(|seg| {
        let seg = seg.replace('_', "-");
        crates.iter().any(|c| {
            let c = c.replace('_', "-");
            seg.strip_prefix(&c).and_then(|rest| rest.strip_prefix('-')).is_some_and(|rest| {
                // `1.0.0` (registry) or a hex hash (git checkout), not
                // another crate such as `rawler-extra`.
                let first = rest.split('-').next().unwrap_or("");
                first.starts_with(|ch: char| ch.is_ascii_digit())
                    || (first.len() >= 6 && first.chars().all(|ch| ch.is_ascii_hexdigit()))
            })
        })
    })
}

/// A decoder crate panicked on a helper thread while some thread is catching
/// expected panics (see `Config::expected_crates`).
fn expected_elsewhere(ctx: &HookCtx, info: &PanicHookInfo<'_>) -> bool {
    if ctx.expected_crates.is_empty() {
        return false;
    }
    let busy = EXPECTED_ANYWHERE.load(Ordering::SeqCst) > 0 || ctx.ignore_anywhere.is_some_and(|f| f());
    busy && info.location().is_some_and(|l| in_crates(l.file(), ctx.expected_crates))
}

pub(crate) fn install(ctx: HookCtx) {
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        // A panic while Windows is signing out or shutting down is the GUI
        // library being torn down, not a crash (see platform::session_ending).
        if !expected_now(ctx.ignore) && !expected_elsewhere(&ctx, info) && !platform::session_ending() {
            write(&ctx, info);
        }
        prev(info);
    }));
}

fn payload(info: &PanicHookInfo<'_>) -> String {
    if let Some(s) = info.payload().downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = info.payload().downcast_ref::<String>() {
        s.clone()
    } else {
        "(non-string panic payload)".to_string()
    }
}

fn write(ctx: &HookCtx, info: &PanicHookInfo<'_>) {
    let n = COUNT.fetch_add(1, Ordering::Relaxed);
    // A panic storm (e.g. every frame) writes the first few only.
    if n >= 5 {
        return;
    }
    let loc = info.location().map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column())).unwrap_or_default();
    let msg = payload(info);
    let bt = std::backtrace::Backtrace::force_capture().to_string();
    let thread = std::thread::current().name().unwrap_or("?").to_string();
    let pid = std::process::id();
    let now = store::unix_now();

    // Human-readable copy for the user, local only.
    let _ = fs::create_dir_all(&ctx.log_dir);
    let stamp = platform::local_stamp();
    let mut path = ctx.log_dir.join(format!("crash-{stamp}.txt"));
    if path.exists() {
        path = ctx.log_dir.join(format!("crash-{stamp}-{pid}-{n}.txt"));
    }
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(&path) {
        let _ = write!(
            f,
            "{} {} 閃退報告（只存在這台電腦，不會自動上傳）\r\n時間：{stamp}\r\n程序編號：{pid}\r\n執行緒：{thread}\r\n位置：{loc}\r\n訊息：{msg}\r\n\r\n呼叫堆疊：\r\n{}\r\n",
            ctx.display_name,
            ctx.version,
            bt.replace('\n', "\r\n"),
        );
    }

    // Machine record for the next start (message is not included: it is never sent).
    // The flag (which hides the "abnormal exit" record) only once the panic
    // record is safely on disk.
    let written = store::write_pending(
        &ctx.pending_dir,
        &format!("{now}-{pid}-{n}-panic"),
        &Pending {
            kind: "panic".into(),
            code: "E0000".into(),
            version: ctx.version.clone(),
            location: loc,
            backtrace: bt,
        },
    );
    if written.is_ok() {
        let _ = fs::write(&ctx.panicked_flag, b"1");
    }
    let _ = &ctx.app;
}

#[cfg(test)]
mod tests {
    use super::in_crates;

    #[test]
    fn panic_locations_are_matched_to_whole_crate_names() {
        let c = &["rawler"];
        assert!(in_crates(r"cargo\registry\src\index.crates.io-1949cf8c6b5b557f\rawler-0.8.0\src\decoders\raf\fuji_decompressor.rs", c));
        assert!(in_crates("/home/x/.cargo/registry/src/index/rawler-0.7.2/src/lib.rs", c));
        assert!(in_crates("cargo/git/checkouts/rawler-a1b2c3d4e5/abc1234/src/lib.rs", c));
        // Other crates and the app itself never match.
        assert!(!in_crates(r"cargo\registry\src\index\rawler-extra-1.0.0\src\lib.rs", c));
        assert!(!in_crates(r"cargo\registry\src\index\image-0.25.6\src\lib.rs", c));
        assert!(!in_crates(r"oculante\src\image_loader.rs", c));
        assert!(!in_crates("rawler.rs", c));
        // `-` and `_` are the same in crate names.
        assert!(in_crates("index/little_exif-0.6.1/src/lib.rs", &["little-exif"]));
        assert!(!in_crates("anything", &[]));
    }
}
