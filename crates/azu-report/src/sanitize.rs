//! Turn raw local data (panic locations, backtraces, hardware names) into
//! values that pass the whitelist, or drop them.

use crate::schema::schema;

/// Raw panic location (`C:\Users\x\proj\krokiet\src\model.rs:214:9`,
/// `src\main.rs:10:5`, `/rustc/<hash>/library/core/src/option.rs:2:3`,
/// `C:\Users\x\.cargo\registry\src\index.crates.io-xxx\slint-1.17.0\src\lib.rs:5:1`)
/// into `root/src/.../file.rs:line`, or an empty string when it is not one of
/// our modules or a known crate.
pub fn location(app: &str, raw: &str) -> String {
    let s = schema();
    if app == "AzuMeowPlay" {
        let m = raw.trim().to_ascii_lowercase();
        let loc = format!("mpv/{m}");
        return if s.valid_location(app, &loc) { loc } else { String::new() };
    }
    let main_root = s.app(app).map(|a| a.main_root.clone()).unwrap_or_default();
    let unified = raw.trim().replace('\\', "/");
    // Keep "file:line" and drop a trailing ":column".
    let (path, line) = match split_line(&unified) {
        Some(x) => x,
        None => return String::new(),
    };
    let segs: Vec<&str> = path.split('/').filter(|x| !x.is_empty() && *x != ".").collect();
    if segs.contains(&"..") {
        return String::new();
    }
    // Find the last "<root>/src/" pair, where <root> may carry a "-1.2.3" version.
    let mut found = None;
    for i in (0..segs.len().saturating_sub(1)).rev() {
        if segs[i + 1] == "src" {
            found = Some(i);
            break;
        }
    }
    let candidate = match found {
        Some(i) => {
            let root = strip_version(segs[i]).replace('-', "_");
            let root = match root.as_str() {
                "library" => return String::new(),
                _ => root,
            };
            let mut out = root;
            for seg in &segs[i + 1..] {
                out.push('/');
                out.push_str(seg);
            }
            out
        }
        None if segs.first() == Some(&"src") && !main_root.is_empty() => {
            format!("{main_root}/{}", segs.join("/"))
        }
        None => return String::new(),
    };
    // std paths look like ".../library/core/src/option.rs": the root before src is "core".
    let loc = format!("{candidate}:{line}");
    if s.valid_location(app, &loc) {
        loc
    } else {
        String::new()
    }
}

fn split_line(s: &str) -> Option<(&str, u32)> {
    // path:line[:col]
    let mut parts = s.rsplitn(3, ':');
    let last = parts.next()?;
    let mid = parts.next()?;
    let rest = parts.next();
    if let (Ok(col_or_line), Ok(line)) = (last.parse::<u32>(), mid.parse::<u32>()) {
        let _ = col_or_line;
        return Some((rest?, line));
    }
    if let Ok(line) = last.parse::<u32>() {
        let path_end = s.len() - last.len() - 1;
        return Some((&s[..path_end], line));
    }
    None
}

fn strip_version(seg: &str) -> String {
    // "slint-1.17.0" -> "slint", "windows-sys-0.61.2" -> "windows-sys"
    if let Some(pos) = seg.char_indices().find(|(i, c)| {
        *c == '-' && seg[i + 1..].chars().next().is_some_and(|d| d.is_ascii_digit())
    }) {
        return seg[..pos.0].to_string();
    }
    seg.to_string()
}

/// One symbol name from a backtrace into a whitelisted function path or "?".
pub fn frame(app: &str, raw: &str) -> String {
    let mut f = raw.trim().to_string();
    // Drop the "::h0123456789abcdef" hash suffix.
    if let Some(pos) = f.rfind("::h") {
        let tail = &f[pos + 3..];
        if tail.len() == 16 && tail.chars().all(|c| c.is_ascii_hexdigit()) {
            f.truncate(pos);
        }
    }
    let f = f.replace("{{closure}}", "closure").replace("{closure#0}", "closure");
    let f = f.replace('-', "_");
    if schema().valid_frame(app, &f) {
        f
    } else {
        "?".to_string()
    }
}

/// Frames from the text of `std::backtrace::Backtrace` (lines like
/// `  12: krokiet::model::load` followed by `at path:line`).
pub fn frames_from_backtrace(app: &str, text: &str) -> Vec<String> {
    let s = schema();
    let names: Vec<&str> = text
        .lines()
        .filter_map(|line| {
            let (num, name) = line.trim_start().split_once(": ")?;
            (!num.is_empty() && num.chars().all(|c| c.is_ascii_digit())).then_some(name.trim())
        })
        .collect();
    let machinery = |n: &str| {
        let n = n.trim_start_matches('<');
        s.frame_skip_prefixes.iter().any(|p| n.starts_with(p.as_str()))
            || n.starts_with("core::result::unwrap_failed")
            || n.starts_with("core::option::expect_failed")
            || n.starts_with("core::option::unwrap_failed")
            || n.contains("as core::ops::function::Fn")
            || n.contains("as core::ops::function::FnOnce")
    };
    // Everything up to the last panic-machinery frame is the hook and the unwinder.
    let start = names
        .iter()
        .rposition(|n| {
            let n = n.trim_start_matches('<');
            n.starts_with("core::panicking::")
                || n.starts_with("std::panicking::")
                || n.starts_with("rust_begin_unwind")
                || n.starts_with("core::result::unwrap_failed")
                || n.starts_with("core::option::expect_failed")
                || n.starts_with("core::option::unwrap_failed")
        })
        .map(|i| i + 1)
        .unwrap_or(0);
    let mut out = Vec::new();
    for name in &names[start..] {
        if machinery(name) {
            continue;
        }
        out.push(frame(app, name));
        if out.len() >= s.max_frames {
            break;
        }
    }
    // Trailing runs of "?" carry nothing.
    while out.last().is_some_and(|x| x == "?") {
        out.pop();
    }
    out
}

/// CPU brand string (`13th Gen Intel(R) Core(TM) i7-13700K`) into a model from
/// the pattern list or "其他".
pub fn cpu(raw: &str) -> String {
    let mut s = raw.replace("(R)", "").replace("(r)", "").replace("(TM)", "").replace("(tm)", "");
    if let Some(at) = s.find(" @ ") {
        s.truncate(at);
    }
    let words: Vec<String> = s
        .split_whitespace()
        .filter(|w| {
            let lw = w.to_ascii_lowercase();
            !(lw == "cpu" || lw == "processor" || lw.ends_with("-core") || lw == "gen" || is_ordinal(&lw))
        })
        .map(str::to_string)
        .collect();
    let mut s = words.join(" ");
    for tail in [" with ", " w/ "] {
        if let Some(p) = s.find(tail) {
            s.truncate(p);
        }
    }
    let s = s.trim().to_string();
    if schema().valid_cpu(&s) && s != schema().other {
        s
    } else {
        schema().other.clone()
    }
}

fn is_ordinal(w: &str) -> bool {
    let digits: String = w.chars().take_while(|c| c.is_ascii_digit()).collect();
    !digits.is_empty() && matches!(&w[digits.len()..], "th" | "st" | "nd" | "rd")
}

/// GPU adapter name into a model from the pattern list or "其他".
pub fn gpu(raw: &str) -> String {
    let s = raw.replace("(R)", "").replace("(TM)", "").replace("(tm)", "");
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if schema().valid_gpu(&s) && s != schema().other {
        s
    } else {
        schema().other.clone()
    }
}

/// Total RAM in bytes into a class.
pub fn ram(total_bytes: u64) -> String {
    let gb = total_bytes as f64 / (1024.0 * 1024.0 * 1024.0);
    let r = &schema().ram;
    let i = if gb < 12.0 {
        0
    } else if gb < 24.0 {
        1
    } else if gb < 48.0 {
        2
    } else if gb < 96.0 {
        3
    } else {
        4
    };
    r[i].clone()
}

/// Windows build number into "Windows 11 26300".
pub fn os(build: u32) -> String {
    if !(10000..=99999).contains(&build) {
        return schema().other.clone();
    }
    let major = if build >= 22000 { 11 } else { 10 };
    format!("Windows {major} {build}")
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "AzuMeowClean";

    #[test]
    fn location_keeps_module_and_line() {
        assert_eq!(location(A, r"krokiet\src\model.rs:214:9"), "krokiet/src/model.rs:214");
        assert_eq!(location(A, "krokiet/src/model.rs:214"), "krokiet/src/model.rs:214");
        assert_eq!(location(A, r"C:\Users\王曦\proj\krokiet\src\azu\mod.rs:3:1"), "krokiet/src/azu/mod.rs:3");
        assert_eq!(location(A, r"C:\Users\WANGXI~1\AppData\krokiet\src\main.rs:7:1"), "krokiet/src/main.rs:7");
        assert_eq!(location("AzuMeowTune", r"src\main.rs:10:5"), "hummingbird/src/main.rs:10");
        assert_eq!(location(A, "/rustc/abc123/library/core/src/option.rs:2010:5"), "core/src/option.rs:2010");
        assert_eq!(
            location(A, r"C:\Users\x\.cargo\registry\src\index.crates.io-1949cf8c6b5b557f\slint-1.17.0\src\lib.rs:5:1"),
            "slint/src/lib.rs:5"
        );
    }

    #[test]
    fn long_digit_runs_are_dropped_before_sending() {
        assert_eq!(location(A, r"D:\a\krokiet\src\user_0912345678.rs:12:3"), "");
        assert_eq!(location(A, r"D:\a\krokiet\src\model.rs:123456:3"), "krokiet/src/model.rs:123456");
        assert_eq!(frame(A, "krokiet::customer_12345::load"), "?");
        assert_eq!(frame(A, "krokiet::x86_64::load"), "krokiet::x86_64::load");
    }

    #[test]
    fn location_drops_unknown_or_odd_paths() {
        for bad in [
            r"C:\Users\王曦\secret\src\main.rs:1:1",
            r"\\?\C:\Users\x\evil\src\a.rs:1:1",
            "file:///C:/Users/x/evil/src/a.rs:1:1",
            "C%3A%5CUsers%5Cx%5Cevil%5Csrc%5Ca.rs:1:1",
            r"E:\target\azuclean\release\build\krokiet-abc\out\main_window.rs:12:1",
            "krokiet/src/../../etc/passwd.rs:1",
            "krokiet/src/model.rs",
            "krokiet/src/my file.rs:1",
            "krokiet/src/檔案.rs:1",
            "mailto:a@b.com:1",
            "https://example.com/krokiet/src/a.rs:1",
            "",
        ] {
            let got = location(A, bad);
            assert!(
                got.is_empty() || !got.contains("evil"),
                "should be dropped: {bad} -> {got}"
            );
            assert!(schema().valid_location(A, &got), "{got}");
        }
        assert_eq!(location(A, r"C:\Users\王曦\secret\src\main.rs:1:1"), "");
        assert_eq!(location(A, "file:///C:/Users/x/evil/src/a.rs:1:1"), "");
        assert_eq!(location(A, "C%3A%5CUsers%5Cx%5Cevil%5Csrc%5Ca.rs:1:1"), "");
    }

    #[test]
    fn mpv_location_uses_module_list() {
        assert_eq!(location("AzuMeowPlay", "ffmpeg/video"), "mpv/ffmpeg/video");
        assert_eq!(location("AzuMeowPlay", "vo/gpu-next"), "mpv/vo/gpu-next");
        assert_eq!(location("AzuMeowPlay", "my_private_script"), "");
        assert_eq!(location("AzuMeowPlay", r"C:\Users\x"), "");
    }

    #[test]
    fn frames_whitelist() {
        assert_eq!(frame(A, "krokiet::model::load::h0123456789abcdef"), "krokiet::model::load");
        assert_eq!(frame(A, "krokiet::main::{{closure}}"), "krokiet::main::closure");
        assert_eq!(frame(A, "secret_crate::do_it"), "?");
        assert_eq!(frame(A, "<alloc::vec::Vec<T> as core::ops::drop::Drop>::drop"), "?");
        assert_eq!(frame(A, r"C:\Users\x\a.exe"), "?");
        let bt = "   0: std::backtrace_rs::backtrace::trace\n             at /rustc/x/library/std/src/a.rs:1\n   1: std::panicking::begin_panic_handler\n   2: core::panicking::panic_fmt\n   3: krokiet::model::load\n             at C:\\Users\\x\\krokiet\\src\\model.rs:5\n   4: mystery::thing\n   5: krokiet::main\n   6: mystery::other\n";
        assert_eq!(frames_from_backtrace(A, bt), vec!["krokiet::model::load", "?", "krokiet::main"]);
        // Real shape: hook and unwinder frames first, some of them generic.
        let bt2 = "   0: azu_report::hook::write\n   1: <alloc::boxed::Box<F,A> as core::ops::function::Fn<Args>>::call\n   2: std::panicking::panic_with_hook\n   3: std::panicking::panic_handler::{{closure}}\n   4: std::sys::backtrace::__rust_end_short_backtrace\n   5: core::panicking::panic_fmt\n   6: core::panicking::panic_bounds_check\n   7: krokiet::model::load\n   8: std::sys::backtrace::__rust_begin_short_backtrace\n   9: krokiet::main\n  10: std::rt::lang_start_internal\n  11: BaseThreadInitThunk\n";
        assert_eq!(frames_from_backtrace(A, bt2), vec!["krokiet::model::load", "krokiet::main"]);
    }

    #[test]
    fn frames_capped_at_15() {
        let mut bt = String::new();
        for i in 0..40 {
            bt.push_str(&format!("  {i}: krokiet::f{i}\n"));
        }
        assert_eq!(frames_from_backtrace(A, &bt).len(), 15);
    }

    #[test]
    fn cpu_names() {
        assert_eq!(cpu("AMD Ryzen 7 7800X3D 8-Core Processor           "), "AMD Ryzen 7 7800X3D");
        assert_eq!(cpu("13th Gen Intel(R) Core(TM) i7-13700K"), "Intel Core i7-13700K");
        assert_eq!(cpu("Intel(R) Core(TM) i5-8250U CPU @ 1.60GHz"), "Intel Core i5-8250U");
        assert_eq!(cpu("Intel(R) Core(TM) Ultra 7 155H"), "Intel Core Ultra 7 155H");
        assert_eq!(cpu("AMD Ryzen 5 5600H with Radeon Graphics"), "AMD Ryzen 5 5600H");
        assert_eq!(cpu("AMD Ryzen AI 9 HX 370 w/ Radeon 890M"), "AMD Ryzen AI 9 HX 370");
        assert_eq!(cpu("Wang's custom CPU"), "其他");
        assert_eq!(cpu(""), "其他");
    }

    #[test]
    fn gpu_names() {
        assert_eq!(gpu("NVIDIA GeForce RTX 4070"), "NVIDIA GeForce RTX 4070");
        assert_eq!(gpu("NVIDIA GeForce RTX 4060 Laptop GPU"), "NVIDIA GeForce RTX 4060 Laptop GPU");
        assert_eq!(gpu("AMD Radeon RX 7900 XTX"), "AMD Radeon RX 7900 XTX");
        assert_eq!(gpu("AMD Radeon(TM) Graphics"), "AMD Radeon Graphics");
        assert_eq!(gpu("Intel(R) UHD Graphics 770"), "Intel UHD Graphics 770");
        assert_eq!(gpu("Intel(R) Arc(TM) A770 Graphics"), "Intel Arc A770 Graphics");
        assert_eq!(gpu("NVIDIA GeForce RTX 4070 (driver 566.36)"), "其他");
        assert_eq!(gpu("Microsoft Basic Render Driver"), "其他");
    }

    #[test]
    fn ram_and_os() {
        let g = 1024u64 * 1024 * 1024;
        assert_eq!(ram(4 * g), "8GB 級");
        assert_eq!(ram(8 * g - 300 * 1024 * 1024), "8GB 級");
        assert_eq!(ram(16 * g - 400 * 1024 * 1024), "16GB 級");
        assert_eq!(ram(32 * g), "32GB 級");
        assert_eq!(ram(64 * g), "64GB 級");
        assert_eq!(ram(128 * g), "更多");
        assert_eq!(os(26300), "Windows 11 26300");
        assert_eq!(os(19045), "Windows 10 19045");
        assert_eq!(os(7), "其他");
    }
}
