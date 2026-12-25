//! azu-report.exe：阿梓喵影（mpv）用的錯誤回報小工具。
//!
//! azu.lua 只把錯誤事件寫進檔案，再用固定參數呼叫這支程式；這裡負責記號檔、
//! 預覽視窗、排隊和上傳，格式驗證跟其他 4 個程式共用 azu-report 套件。
//!
//!   azu-report.exe start <mpv 程序編號> <版本>   mpv 開啟時：建記號檔、處理上次的問題
//!   azu-report.exe stop <mpv 程序編號>           mpv 正常關閉時：刪記號檔
//!   azu-report.exe mode ask|auto|never           設定（阿梓設定選單）
//!   azu-report.exe open-logs                     打開紀錄資料夾
//!   azu-report.exe mkdir <完整路徑>              建資料夾（Lua 不經過 cmd.exe，路徑有 & 也沒事）
//!   azu-report.exe issue <版本>                  開 GitHub 回報問題頁
//!   azu-report.exe demo                          顯示一份範例預覽（截圖、測試用）

#![cfg_attr(not(test), windows_subsystem = "windows")]

use azu_report::{report, store, Config, Mode};

const APP: &str = "AzuMeowPlay";
const NAME: &str = "阿梓喵影";
const REPO: &str = "xupejcj6046-cmd/AzuMeowPlay";
/// mpv 執行檔可能的名字（小寫）。
const IMAGES: [&str; 2] = ["azumeowplay.exe", "mpv.exe"];

fn cfg(version: &str) -> Config {
    let mut c = Config::new(APP, NAME, version, REPO);
    c.ask_delay = std::time::Duration::from_millis(0);
    c
}

fn valid_version(v: &str) -> Option<&str> {
    azu_report::schema::schema().valid_version(v).then_some(v)
}

/// FILETIME (100 ns since 1601) when Windows last started.
#[cfg(windows)]
fn boot_filetime() -> u64 {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::SystemInformation::{GetSystemTimeAsFileTime, GetTickCount64};
    let mut f = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    unsafe { GetSystemTimeAsFileTime(&mut f) };
    let now = ((f.dwHighDateTime as u64) << 32) | f.dwLowDateTime as u64;
    now.saturating_sub(unsafe { GetTickCount64() } * 10_000)
}

#[cfg(not(windows))]
fn boot_filetime() -> u64 {
    0
}

/// Is `pid` an mpv process, and when did it start?
fn mpv_process(pid: u32) -> Option<u64> {
    let (name, created) = azu_report::platform::image_name(pid)?;
    IMAGES.contains(&name.as_str()).then_some(created)
}

fn start(pid: u32, version: &str) -> i32 {
    let Some(created) = mpv_process(pid) else { return 2 };
    let rep = azu_report::helper(cfg(version), pid, created);
    // mpv 關掉時問題還沒回答：直接結束，報告留到下次開啟再問（不然這支會一直開著，
    // 解除安裝也刪不掉它）。
    let watch = azu_report::TargetWatch::start(
        move || azu_report::platform::wait_for_exit(pid, created),
        || std::process::exit(0),
    );
    // 記號檔（mpv 的程序編號＋啟動時間）。
    let _ = std::fs::create_dir_all(rep.paths.run());
    let _ = std::fs::write(&rep.marker.path, format!("version={version}\n"));
    // 開機前留下的記號：mpv 沒機會收到關機通知，分不出關機還是斷電，不算。
    let boot = boot_filetime();
    let alive = move |p: u32, c: u64| c < boot || azu_report::platform::is_alive(p, c);
    // 鎖檔的主人照實際的程序判斷：開機前算「還在跑」只適用記號檔，
    // 不然重開機前中途結束留下的鎖永遠拿不回來。
    let s = rep.process_with(
        azu_report::platform::hardware,
        |reps| watch.ask(|| azu_report::dialog::show(NAME, reps)).flatten(),
        |r| azu_report::upload::send(rep.endpoint(), r),
        &alive,
        &azu_report::platform::is_alive,
    );
    let _ = s;
    // 開機前的記號在上面被當成「還在跑」而略過，這裡清掉。
    if let Ok(rd) = std::fs::read_dir(rep.paths.run()) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if let Some(c) = name
                .strip_prefix("run-")
                .and_then(|r| r.split_once('-'))
                .and_then(|(_, rest)| rest.split('.').next())
                .and_then(|c| c.parse::<u64>().ok())
            {
                if c < boot {
                    let _ = std::fs::remove_file(e.path());
                }
            }
        }
    }
    0
}

/// mpv 正常關閉。`start` 是不等它跑完的，mpv 一開就關時 `stop` 可能比 `start`
/// 寫記號檔還早，所以除了刪記號檔，還留一個 `.stopped`：記號檔旁邊有它就算正常結束。
fn stop(pid: u32) -> i32 {
    let Some(base) = store::default_base(APP) else { return 1 };
    let run = base.join("run");
    // mpv 這時還在跑（Lua 在 shutdown 時同步呼叫），查得到啟動時間；
    // 只動這一次執行的檔案，同一個程序編號以前閃退留下的記號不碰。
    let Some(created) = mpv_process(pid) else { return 2 };
    let m = azu_report::marker::Marker::for_run(&run, pid, created);
    for f in [&m.path, &m.panicked, &m.last] {
        let _ = std::fs::remove_file(f);
    }
    let _ = std::fs::create_dir_all(&run);
    let _ = std::fs::write(&m.stopped, b"");
    0
}

fn demo() -> i32 {
    let hw = azu_report::platform::hardware();
    let a = report::build(APP, "0.41.0-azu1", "error", "E2004", "ffmpeg/video", "", &hw).unwrap();
    let b = report::build(APP, "0.41.0-azu1", "abnormal_exit", "E0000", "", "", &hw).unwrap();
    let d = azu_report::dialog::show(NAME, &[a, b]);
    println!("{d:?}");
    0
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let a: Vec<&str> = args.iter().map(String::as_str).collect();
    let code = match a.as_slice() {
        ["start", pid, version] => match (pid.parse::<u32>(), valid_version(version)) {
            (Ok(p), Some(v)) => start(p, v),
            _ => 1,
        },
        ["stop", pid] => pid.parse::<u32>().map(stop).unwrap_or(1),
        ["mode", m] => {
            let mode = match *m {
                "ask" => Mode::Ask,
                "auto" => Mode::Auto,
                "never" => Mode::Never,
                _ => std::process::exit(1),
            };
            let rep = azu_report::helper(cfg("0.0.0"), 0, 0);
            if rep.set_mode(mode).is_ok() {
                0
            } else {
                1
            }
        }
        ["get-mode"] => {
            let rep = azu_report::helper(cfg("0.0.0"), 0, 0);
            // 給 Lua 讀：寫進檔案，不印到主控台（這支沒有主控台）。
            let m = match rep.mode() {
                Mode::Ask => "ask",
                Mode::Auto => "auto",
                Mode::Never => "never",
            };
            let _ = std::fs::write(rep.paths.base.join("mode.txt"), m);
            0
        }
        ["open-logs"] => {
            let rep = azu_report::helper(cfg("0.0.0"), 0, 0);
            if rep.open_log_folder() {
                0
            } else {
                1
            }
        }
        ["issue", version] => match valid_version(version) {
            Some(v) => {
                let rep = azu_report::helper(cfg(v), 0, 0);
                if rep.open_issue() {
                    0
                } else {
                    1
                }
            }
            None => 1,
        },
        ["mkdir", dir] => {
            let p = std::path::Path::new(dir);
            if p.is_absolute() && std::fs::create_dir_all(p).is_ok() {
                0
            } else {
                1
            }
        }
        ["demo"] => demo(),
        _ => 1,
    };
    std::process::exit(code);
}
