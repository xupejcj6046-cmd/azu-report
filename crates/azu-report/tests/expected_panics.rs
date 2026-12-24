//! The panic hook ignores panics an app catches on purpose (corrupt input in a
//! decoder) and records the others. Own test binary: the hook is process-wide.

use std::sync::atomic::{AtomicBool, Ordering};

static LIB_SCOPE: AtomicBool = AtomicBool::new(false);
fn lib_scope() -> bool {
    LIB_SCOPE.load(Ordering::SeqCst)
}

fn pending_count(dir: &std::path::Path) -> usize {
    std::fs::read_dir(dir).map(|d| d.count()).unwrap_or(0)
}

#[test]
fn expected_panics_are_not_reported_but_others_are() {
    let tmp = tempfile::tempdir().unwrap();
    let mut cfg = azu_report::Config::new("AzuMeowClean", "阿梓喵清", "12.0.2-zhtw.1", "xupejcj6046-cmd/AzuMeowClean");
    cfg.base_dir = Some(tmp.path().join("state"));
    cfg.log_dir = Some(tmp.path().join("logs"));
    cfg.ignore_panic = Some(lib_scope);
    let rep = azu_report::init(cfg);
    let pending = tmp.path().join("state").join("pending");
    let crashes = || std::fs::read_dir(tmp.path().join("logs")).map(|d| d.count()).unwrap_or(0);

    // 1. Marked with the crate helper.
    let r = azu_report::catch_expected(|| -> u32 { panic!("corrupt image") });
    assert!(r.is_err());
    // 2. Marked by the library's own predicate (czkawka_core style).
    LIB_SCOPE.store(true, Ordering::SeqCst);
    assert!(std::panic::catch_unwind(|| -> u32 { panic!("corrupt tag") }).is_err());
    LIB_SCOPE.store(false, Ordering::SeqCst);
    // Nested helper calls restore the outer state.
    let _ = azu_report::catch_expected(|| azu_report::catch_expected(|| ()));
    assert_eq!(pending_count(&pending), 0, "expected panics must not leave a report");
    assert_eq!(crashes(), 0, "expected panics must not leave a crash file");

    // 3. An ordinary panic (thread dies) is recorded.
    let _ = std::thread::spawn(|| panic!("real bug")).join();
    assert_eq!(pending_count(&pending), 1);
    assert_eq!(crashes(), 1);
    assert!(rep.mode() == azu_report::Mode::Ask);
}
