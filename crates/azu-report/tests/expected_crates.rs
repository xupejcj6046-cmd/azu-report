//! A decoder that hands work to helper threads (rawler uses rayon) panics on
//! a helper thread where no `catch_expected` is active. While an expected
//! panic is being caught somewhere, a panic located in a listed decoder crate
//! is not a crash; any other panic still is. Own test binary: the hook is
//! process-wide.

use std::sync::mpsc;

fn count(d: &std::path::Path) -> usize {
    std::fs::read_dir(d).map(|d| d.count()).unwrap_or(0)
}

// Stands in for a decoder crate: its panics are located in
// `fakedec-1.0.0/src/lib.rs`, the way a registry crate's are.
#[path = "fakedec-1.0.0/src/lib.rs"]
mod fakedec;
use fakedec::decoder_panic;

#[test]
fn decoder_panic_on_a_helper_thread_is_expected_only_while_catching() {
    let tmp = tempfile::tempdir().unwrap();
    let mut cfg = azu_report::Config::new("AzuMeow", "阿梓喵圖", "1.0.0-rc.4-zhtw.9", "xupejcj6046-cmd/AzuMeow");
    cfg.base_dir = Some(tmp.path().join("state"));
    cfg.log_dir = Some(tmp.path().join("logs"));
    cfg.expected_crates = &["fakedec"];
    let _rep = azu_report::init(cfg);
    let pending = tmp.path().join("state").join("pending");

    // Not inside catch_expected anywhere: a real crash.
    let _ = std::thread::spawn(decoder_panic).join();
    assert_eq!(count(&pending), 1);

    // The main thread is decoding (catch_expected); the decoder's helper
    // thread panics: expected.
    let (go, wait) = mpsc::channel::<()>();
    let (done, finished) = mpsc::channel::<()>();
    let helper = std::thread::spawn(move || {
        wait.recv().unwrap();
        let r = std::thread::spawn(decoder_panic).join();
        done.send(()).unwrap();
        assert!(r.is_err());
    });
    let r = azu_report::catch_expected(|| {
        go.send(()).unwrap();
        finished.recv().unwrap();
    });
    assert!(r.is_ok());
    helper.join().unwrap();
    assert_eq!(count(&pending), 1, "decoder panic on a helper thread is not a crash");

    // A panic located elsewhere during the same window is still a crash.
    let r = azu_report::catch_expected(|| {
        let _ = std::thread::spawn(|| {
            let v: Vec<u8> = Vec::new();
            let _ = std::hint::black_box(&v)[3];
        })
        .join();
    });
    assert!(r.is_ok());
    assert_eq!(count(&pending), 2);
}
