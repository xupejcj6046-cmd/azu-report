//! A tiny program for the end-to-end update test (`scripts/update-e2e.ps1`).
//! Built several times with a different `AZU_DEMO_VERSION`; with `AZU_DEMO_CRASH`
//! set at build time it quits before saying it started, like a broken release.
//! It writes what happens to `demo-log.txt` next to itself.

use std::io::Write;
use std::sync::atomic::AtomicBool;

const VERSION: &str = match option_env!("AZU_DEMO_VERSION") {
    Some(v) => v,
    None => "1.0.0",
};

fn log(line: &str) {
    let path = std::env::current_exe().unwrap().with_file_name("demo-log.txt");
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "{line}");
    }
}

fn main() {
    if azu_update::run_helper_if_asked() {
        return;
    }
    let server = std::env::var("AZU_DEMO_SERVER").unwrap_or_default();
    let public = std::env::var("AZU_DEMO_PUBLIC").unwrap_or_default();
    let cfg = azu_update::Config::new("AzuDemo", VERSION, "test/demo", azu_update::Kind::Portable)
        .with_test_server(&server)
        .with_test_key("test-key", &public);
    let notice = azu_update::startup(&cfg);
    log(&format!("start {VERSION} {notice:?}"));
    if option_env!("AZU_DEMO_CRASH").is_some() {
        log(&format!("crash {VERSION}"));
        std::process::exit(3);
    }
    // "The window is up."
    std::thread::sleep(std::time::Duration::from_millis(300));
    azu_update::confirm_started(&cfg);
    if std::env::args().nth(1).as_deref() == Some("--update") {
        match azu_update::check(&cfg) {
            Ok(Some(u)) => {
                log(&format!("found {} notes={:?}", u.version, u.notes));
                let cancel = AtomicBool::new(false);
                match azu_update::download(&cfg, &u, &cancel, &mut |_, _| {}) {
                    Ok(ready) => match ready.install_and_restart() {
                        Ok(()) => log("installing"),
                        Err(e) => log(&format!("install error {e:?}")),
                    },
                    Err(e) => log(&format!("download error {e:?}")),
                }
            }
            Ok(None) => log("no update"),
            Err(e) => log(&format!("check error {e:?}")),
        }
        return;
    }
    // Stay a moment (the backup is removed a few seconds after confirming).
    std::thread::sleep(std::time::Duration::from_secs(4));
    log(&format!("exit {VERSION}"));
}
