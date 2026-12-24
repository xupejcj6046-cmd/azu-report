//! End-to-end against a local server (`wrangler dev`):
//!   1. `e2e crash <base>`  : init + panic in the main thread (process dies, files written)
//!   2. `e2e abort <base>`  : init + abort (no hook: only the marker is left)
//!   3. `e2e next <base>`   : next start in "auto" mode: build, queue, upload to AZU_REPORT_ENDPOINT
use std::path::PathBuf;

fn cfg(base: &str) -> azu_report::Config {
    let mut c = azu_report::Config::new("AzuMeowClean", "阿梓喵清", "12.0.2-azu.1", "xupejcj6046-cmd/AzuMeowClean");
    c.base_dir = Some(PathBuf::from(base).join("state"));
    c.log_dir = Some(PathBuf::from(base).join("logs"));
    c
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let (what, base) = (a[1].as_str(), a[2].as_str());
    let rep = azu_report::init(cfg(base));
    match what {
        "crash" => {
            let v: Vec<u8> = Vec::new();
            let _ = v[3]; // index out of bounds -> panic
        }
        "abort" => std::process::abort(),
        "next" => {
            rep.set_mode(azu_report::Mode::Auto).unwrap();
            let s = rep.process(
                azu_report::platform::hardware,
                |_| None,
                |r| {
                    println!("SEND {}", r.to_json());
                    azu_report::upload::send(rep.endpoint(), r)
                },
                &|p, c| azu_report::platform::is_alive(p, c),
            );
            println!("SUMMARY {s:?} endpoint={}", rep.endpoint());
            rep.finish();
        }
        _ => {}
    }
}
