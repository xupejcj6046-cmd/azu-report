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

## 一鍵更新（azu-update）

`crates/azu-update` 是一鍵更新用的 Rust 套件，`crates/azu-update-tool` 是發版用的小工具。這份 README 前面講的都是錯誤回報，兩者互不依賴。

**更新清單**：每個 Release 附兩個檔案。`azu-update.json` 寫程式名、版本、架構、種類（免安裝 `portable`／安裝檔 `installer`）、更新內容，還有每個檔案的網址、大小和 SHA-256。`azu-update.json.sig` 是這份清單的 Ed25519 簽名。程式只認內建的公鑰（`crates/azu-update/src/sign.rs`），下面任一種情況都不裝：

- 簽名不對
- 程式名、架構、種類不對
- 版本沒有比現在新（不降級）
- 檔名會跑出程式資料夾
- 網址不是這個倉庫的 Release

私鑰只放在發版的電腦上，不進 git。

**換新版的流程（免安裝版）**：

1. 「檢查更新」只下載清單，先顯示更新內容。
2. 使用者按「下載並更新」才下載。檔案放在程式旁邊的 `.azu-update\staged\`，下載前會先檢查磁碟空間，下載完驗大小和雜湊。
3. 把要換掉的檔案備份到 `.azu-update\backup\`，再把舊程式複製一份當小幫手，程式就結束。
4. 小幫手等程式完全關掉才換檔，換完開新版。
5. 新版的主視窗出來後呼叫 `confirm_started`，小幫手才結束，備份才刪掉。

出狀況時會這樣處理：

- **新版 90 秒內沒回報**（開不起來、閃退）：自動換回舊版並重開，舊版開啟時會收到「換回舊版」的通知。
- **檔案被別的程式開著**：換到一半就停，全部換回。
- **換到一半斷電**：下次開啟依照日誌（`.azu-update\journal.json`）把檔案換回。換回時先把舊檔複製到旁邊、寫進磁碟後才蓋過去，換回途中再斷電也不會留下寫一半的程式，下次開啟會接著換完。
- **日誌讀不到或內容不對**：不清任何東西，備份留著，下次開啟再試。
- **下載後檔案被動過**：小幫手換檔前會再對一次 SHA-256，不符就不換。
- **新版沒有小幫手在看，連開 2 次都沒回報**：第 3 次開啟時換回。
- **程式資料夾不能寫**（唯讀隨身碟、沒權限、程式設成唯讀），或**程式改過檔名**：回傳 `NeedsManual`，由程式開下載頁讓使用者自己換。

整個過程不會要求系統管理員權限。同一時間只會跑一個更新。

**安裝版**：下載並驗過安裝檔後執行它，程式結束。

**接進程式**（`Cargo.toml` 釘提交，跟 azu-report 一樣）：

```rust
fn main() {
    if azu_update::run_helper_if_asked() { return; }          // 一定要放第一行，比錯誤回報和單一視窗檢查都早
    // VERSION 要寫成完整的常數，跟發版用的版本一字不差，例如
    // const VERSION: &str = concat!(env!("CARGO_PKG_VERSION"), "-azu.1");
    // 對不上的話新版永遠「沒開成功」，每次都會被換回舊版；發版腳本會在 exe 裡找這串字。
    let up = azu_update::Config::new("AzuMeowClean", VERSION, "xupejcj6046-cmd/AzuMeowClean", azu_update::Kind::Portable);
    let notice = azu_update::startup(&up);                     // RolledBack 要告訴使用者一次
    // ……主視窗出來後……
    azu_update::confirm_started(&up);
}
// 「檢查更新」放背景執行緒：check → 顯示 notes → download → install_and_restart → 結束程式
```

**發版**（`azu-update-tool`，私鑰只從檔案讀，任何輸出都不會印出私鑰）：

```powershell
azu-update-tool keygen   --dir 私鑰資料夾 --id azu-2026-12      # 只做一次；已有金鑰就拒絕
azu-update-tool manifest --app AzuMeowClean --version 12.0.2-azu.2 --repo owner/AzuMeowClean --tag v12.0.2-azu.2 --kind portable --notes 更新內容.txt --root 編好的資料夾 --out 輸出資料夾 AzuMeowClean.exe
azu-update-tool sign     --key 私鑰資料夾\azu-update-private.key --in 輸出資料夾\azu-update.json
azu-update-tool verify   --in 輸出資料夾\azu-update.json                  # 用內建公鑰驗一次
```

**測試**：

- `cargo test -p azu-update`：清單、簽名、版本比較，還有換檔和換回的每一種情況（斷電、檔案被鎖、新版開不起來、跑著的程式要換回）。
- `scripts\update-e2e.ps1`：在 127.0.0.1 開假伺服器，用測試金鑰跑示範程式（`examples/demo.rs`），實際測 10 種情況：
  1. 正常更新
  2. 新版開不起來會自動換回
  3. 清單被改過
  4. 沒有簽名
  5. 降級
  6. 下載的檔案不符
  7. 檔案被鎖
  8. 程式唯讀
  9. 程式改過檔名
  10. 斷電

  第 1 種也會檢查換上的程式沒有「從網路下載」的標記（Zone.Identifier）。程式用 WinHTTP 下載，Windows 不會加這個標記，所以 SmartScreen 不會因為「剛從網路下載」而攔下。`test-keys` 功能只給這個測試和示範程式用，真的程式不可以開。

## 測試

```powershell
cargo test --all-features
```

```powershell
cd worker; npm install; npx vitest run
```

Rust 程式的本機實測：`scripts\app-e2e.ps1`（暫時的 LOCALAPPDATA，只連本機伺服器，前後查伺服器實收份數）；只能開一份的程式加 `-SingleInstance`，按關閉只縮到系統匣的加 `-TrayApp`（改用登出的方式關）。

本機實測：`npx wrangler d1 migrations apply azu-report --local`、`npx wrangler dev --local`，再讓程式帶 `AZU_REPORT_ENDPOINT=http://127.0.0.1:8787/v1/report` 開啟（這個環境變數只接受本機位址；設了別的位址，報告只會排在本機，不會送到正式伺服器）。故意出錯的隱藏開關是 `AZU_REPORT_SELFTEST`（`panic-main`、`panic-thread`、`error`、`abort`）。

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
- 伺服器不驗證報告是不是真的從阿梓系列程式送出（桌面程式放不了不外洩的密鑰）。有人刻意灌假報告，可以吃掉當下已放出的額度、讓統計失真；按小時放出額度和頻率限制只能減輕，不能完全擋住。
- 硬體欄位（Windows 版本、CPU、顯示卡、記憶體級距）合起來，在使用者很少時可能看得出是同一台電腦的多份報告；資料表只有能讀 D1 的人看得到。
