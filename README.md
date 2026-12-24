# azu-report 阿梓系列錯誤回報

阿梓系列 5 個電腦版程式（喵圖、喵影、喵音、喵截、喵清）共用的錯誤回報。MIT 授權。

## 會傳什麼

使用者同意後才傳，而且只傳下面這些固定格式的欄位，格式定義在 `crates/azu-report/schema/report-v1.json`，程式端和伺服器端用同一份：

| 欄位 | 例子 |
|---|---|
| app | `AzuMeowClean` |
| version | `12.0.2-azu.1` |
| kind | `panic`（閃退）／`abnormal_exit`（非正常結束）／`error`（出錯但沒關） |
| code | `E1203`，沒定義的錯誤是 `E0000` |
| location | `krokiet/src/model.rs:214`，只收自己的程式模組和已知套件，其他整欄丟掉 |
| frames | 最多 15 個函式名稱，不認得的換成 `?` |
| os | `Windows 11 26300` |
| cpu、gpu | 型號，比不到型號清單就送 `其他` |
| ram | `8GB 級`／`16GB 級`／`32GB 級`／`64GB 級`／`更多` |
| fingerprint | 前 4 欄算出來的 16 碼 |

不傳錯誤訊息原文、紀錄內容、路徑、檔名、網址、IP、使用者名稱、電腦名稱、時區、語系或任何固定編號。完整的錯誤紀錄只留在使用者自己的電腦。

## 裡面有什麼

- `crates/azu-report`：Rust 套件。閃退攔截（只寫檔，不連網）、每次執行一個記號檔（判斷非正常結束）、欄位驗證、硬體型號比對、排隊（連不上網時最多留 5 份、7 天）、上傳（WinHTTP，10 秒逾時）、預覽視窗（Windows 原生視窗）。
- `crates/azu-report-tool`：`azu-report.exe`，給阿梓喵影（mpv）用。`mpv/azu-report.lua` 只把錯誤事件寫進檔案，再用固定參數呼叫它。
- `worker`：Cloudflare Worker＋D1。只有 `POST /v1/report`，只收 2 KB 以內、欄位完全符合格式的 JSON；同一天、同一個指紋、同一組硬體只存一列加次數；每個指紋最多留 20 份樣本；每天最多 2,000 份，按小時放出（UTC 第 h 點結束前最多 (h+1)/24），只看一列計數；同一個連線位置每分鐘 10 份，IPv6 以 /64 算；模組或函式名稱有 5 位數以上連續數字就拒收；資料表沒有 IP 欄位；每天清掉 90 天以前的資料。
- `worker/scripts/summary.mjs`：整理成「哪個程式、哪一版、哪個錯、出現幾次、在哪些顯示卡上」。
- `scripts`：編譯時換掉建置電腦路徑的參數（`remap-flags.ps1`）和 exe 檢查（`check-build-paths.ps1`）。設了 `RUSTFLAGS` 之後 cargo 不再讀 `.cargo\config.toml` 的 rustflags，所以 `remap-flags.ps1` 會把專案裡套用到 Windows 的那幾個參數一起帶上（例如阿梓喵清的 `/STACK`，少了會閃退），讀不懂就直接停下來。C 程式庫（例如喵圖的 openjpeg）的 assert 會把原始碼路徑寫進 exe，Rust 的參數管不到，加 `-C` 改印給 MSVC 用的 `CFLAGS`（`/d1trimfile`）。

## 設定存在哪

`%LOCALAPPDATA%\<程式英文名>\azu-report\`：同意設定、排隊中的報告、記號檔。不存在程式資料夾，也不跟「設定匯出匯入」走，所以把免安裝資料夾複製給別人，對方不會自動開始回傳。改成「不要傳送」時，排隊中的報告一起清掉；正在上傳的那一輪也會在下一份之前停下來。

同時開好幾份時，只有一份會處理上次的問題（`pass.lock`）。這次執行出的錯，下次開啟才問。預覽視窗還開著程式就被關掉的話，下次開啟會再問一次。Windows 登出或關機時程式裡出的 panic 不記：那時候是視窗函式庫在拆視窗（例如 Tauri 底層的 tao 收到第二個 `WM_ENDSESSION` 會 panic），程式本來就要結束，不算閃退。

## 用法（Rust 程式）

Cargo.toml 釘一個提交，換版本時改 `rev`：

```toml
azu-report = { git = "https://github.com/xupejcj6046-cmd/azu-report", rev = "提交編號" }
```

```rust
let rep = azu_report::init(azu_report::Config::new("AzuMeowClean", "阿梓喵清", "12.0.2-azu.1", "xupejcj6046-cmd/AzuMeowClean"));
rep.startup_check(); // 有上次的問題就問使用者（或依設定自動傳），再送出排隊的報告
// ……程式本體……
rep.finish();        // 正常結束時刪掉記號檔
```

程式活著時出的錯：`rep.error("E1203")`，只寫檔，下次開啟才問。同一個錯誤代碼加同一個位置，每次執行只記一次，全部最多 20 筆。

刻意攔下來的 panic（例如壞檔讓解碼器 panic）不算閃退：用 `azu_report::catch_expected(|| ...)` 取代 `std::panic::catch_unwind`；不能依賴這個套件的函式庫，自己記「現在在攔」的狀態，再把判斷函式交給 `Config::ignore_panic`。有些解碼器會把工作分給別的執行緒（例如 rawler 用 rayon），那些執行緒上沒有「正在攔」的記號；把這種套件列在 `Config::expected_crates`（例如 `&["rawler"]`），任何執行緒正在攔的時候，panic 位置在這些套件裡就不算閃退，其他位置的 panic 照樣記。自己記狀態的函式庫另外把「有沒有任何執行緒在攔」交給 `Config::ignore_anywhere`。

沒有紀錄檔的程式可以開 `logger` 功能：`azu_report::logger::FileLogger::new(資料夾, 前置名, false).muted(&["wgpu_core"]).install()`，只記警告和錯誤，第一次有警告才開檔。

## 阿梓喵影（mpv）

`mpv/azu-report.lua` 放進 `portable_config\scripts\`，`azu-report.exe` 放在 `portable_config\azu\`。腳本只寫檔：mpv 的警告和錯誤寫進 `azu\logs\`，錯誤另外寫成待處理記錄；記號檔、預覽視窗和上傳都交給 `azu-report.exe`，而且只用固定參數呼叫它（指令、程序編號、版本號）。

選單（`input.conf`）：

```
#           script-binding azu-report/show-mode    #! 阿梓設定 > 錯誤回報 > 目前的選項
#           script-binding azu-report/mode-ask     #! 阿梓設定 > 錯誤回報 > 每次問我
#           script-binding azu-report/mode-auto    #! 阿梓設定 > 錯誤回報 > 自動傳送
#           script-binding azu-report/mode-never   #! 阿梓設定 > 錯誤回報 > 不要傳送
#           script-binding azu-report/open-logs    #! 阿梓設定 > 錯誤回報 > 打開紀錄資料夾
#           script-binding azu-report/issue        #! 阿梓設定 > 錯誤回報 > 回報問題
```

本機實測：`mpv\e2e-test.ps1`（用暫時的 LOCALAPPDATA 和 `--no-config`，只連本機伺服器）。

## 測試

```powershell
cargo test --all-features
```

```powershell
cd worker; npm install; npx vitest run
```

Rust 程式的本機實測：`scripts\app-e2e.ps1`（暫時的 LOCALAPPDATA，只連本機伺服器，前後查伺服器實收份數）；只能開一份的程式加 `-SingleInstance`，按關閉只縮到系統匣的加 `-TrayApp`（改用登出的方式關）。

本機實測：`npx wrangler d1 migrations apply azu-report --local`、`npx wrangler dev --local`，再讓程式帶 `AZU_REPORT_ENDPOINT=http://127.0.0.1:8787/v1/report` 開啟（這個環境變數只接受本機位址）。故意出錯的隱藏開關是 `AZU_REPORT_SELFTEST`（`panic-main`、`panic-thread`、`error`、`abort`）。

## 部署伺服器

先用要放伺服器的 Cloudflare 帳號執行 `npx wrangler login`，再到 `worker` 資料夾執行：

```powershell
powershell -File scripts\deploy.ps1
```

腳本會先印出登入的帳號，等你輸入 `y` 才繼續。接著跑測試，建 D1 資料庫 `azu-report`，把 `database_id` 寫進 `wrangler.jsonc`，套用資料表，再部署。最後用一份壞資料試打一次，這份不會寫進資料庫。全部做完會印出 `https://azu-report.<帳號子網域>.workers.dev/v1/report`。同一個帳號重跑也可以，不會重建資料庫。

看統計：`node scripts/summary.mjs --remote 30`。

## 已知限制

- 非正常結束只知道「發生過」和最後一個錯誤位置，拿不到當下的呼叫堆疊。
- 阿梓喵影：mpv 在 Lua 載入前就出的錯抓不到；開機前留下的記號分不出是關機還是斷電，不算。
- 伺服器網址部署後才會填進 `ENDPOINT`，在那之前報告只會排在本機。
- 伺服器不驗證報告是不是真的從阿梓系列程式送出（桌面程式放不了不外洩的密鑰）。有人刻意灌假報告，可以吃掉當下已放出的額度、讓統計失真；按小時放出額度和頻率限制只能減輕，不能完全擋住。
- 硬體欄位（Windows 版本、CPU、顯示卡、記憶體級距）合起來，在使用者很少時可能看得出是同一台電腦的多份報告；資料表只有能讀 D1 的人看得到。
