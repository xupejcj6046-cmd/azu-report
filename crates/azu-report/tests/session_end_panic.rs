//! A panic while Windows is signing out is the GUI library being torn down
//! (tao panics on a second WM_ENDSESSION), not a crash: nothing is recorded,
//! and the marker counts as a normal exit. Own test binary: the hook and the
//! listener are process-wide.

#[cfg(windows)]
#[test]
fn panic_during_sign_out_is_not_a_crash() {
    use azu_report::platform;
    let tmp = tempfile::tempdir().unwrap();
    let mut cfg = azu_report::Config::new("AzuMeowSnap", "阿梓喵截", "1.7.3-azusnap.1", "xupejcj6046-cmd/AzuMeowSnap");
    cfg.base_dir = Some(tmp.path().join("state"));
    cfg.log_dir = Some(tmp.path().join("logs"));
    let _rep = azu_report::init(cfg);
    let pending = tmp.path().join("state").join("pending");
    let run = tmp.path().join("state").join("run");
    let count = |d: &std::path::Path| std::fs::read_dir(d).map(|d| d.count()).unwrap_or(0);

    // Before sign-out a panic is recorded as usual.
    let _ = std::thread::spawn(|| panic!("real bug")).join();
    assert_eq!(count(&pending), 1);

    let mut h = None;
    for _ in 0..100 {
        h = platform::listener_window();
        if h.is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let h = h.expect("listener window");
    assert_eq!(unsafe { platform::send_end_session(h) }, 1);
    assert_eq!(count(&run), 0, "sign-out is a normal exit");

    // What tao does on the second WM_ENDSESSION.
    let _ = std::thread::spawn(|| panic!("cannot move state from Destroyed")).join();
    assert_eq!(count(&pending), 1, "nothing new recorded");
    assert_eq!(count(&run), 0, "no .panicked flag either");
}
