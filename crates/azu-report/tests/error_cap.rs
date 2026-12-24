//! An error repeated every frame must not flood the pending folder.
//! Own test binary: the per-run counter is process-wide.

#[test]
fn same_error_once_and_at_most_twenty_per_run() {
    let tmp = tempfile::tempdir().unwrap();
    let mut cfg = azu_report::Config::new("AzuMeow", "阿梓喵圖", "1.0.0-rc.4-zhtw.9", "xupejcj6046-cmd/AzuMeow");
    cfg.base_dir = Some(tmp.path().join("state"));
    cfg.log_dir = Some(tmp.path().join("logs"));
    let rep = azu_report::init(cfg);
    let pending = tmp.path().join("state").join("pending");
    let count = || std::fs::read_dir(&pending).map(|d| d.count()).unwrap_or(0);

    for _ in 0..100 {
        rep.error_at("E3001", r"oculante\src\app.rs:10:5");
    }
    assert_eq!(count(), 1, "the same code and place is written once");
    rep.error_at("E3002", r"oculante\src\app.rs:10:5");
    assert_eq!(count(), 2, "another code at the same place is a new record");
    for i in 0..100 {
        rep.error_at("E3001", &format!(r"oculante\src\app.rs:{}:5", 100 + i));
    }
    assert_eq!(count(), azu_report::MAX_ERRORS_PER_RUN);
}
