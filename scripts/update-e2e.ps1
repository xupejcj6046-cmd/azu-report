# azu-update 端對端測試：本機假伺服器（只綁 127.0.0.1）＋測試用金鑰＋示範程式。
# 不碰正式金鑰、不連 GitHub。用法：.\scripts\update-e2e.ps1 [-Root 測試資料夾]
param([string]$Root = (Join-Path ([IO.Path]::GetTempPath()) ('azu-update-e2e\' + (Get-Date -Format 'yyyyMMdd-HHmmss'))), [int]$Port = 8799)
[Console]::OutputEncoding = New-Object Text.UTF8Encoding($false)
$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent $PSScriptRoot
$fails = 0
function Check([bool]$ok, [string]$what) { if ($ok) { "  過：$what" } else { "  沒過：$what"; $script:fails++ } }
New-Item -ItemType Directory -Force $Root | Out-Null
$bin = Join-Path $Root 'bin'; $srv = Join-Path $Root 'srv'; $app = Join-Path $Root 'app'; $key = Join-Path $Root 'key'
New-Item -ItemType Directory -Force $bin, $srv, $app | Out-Null

"== 編譯示範程式（1.0.0、1.1.0、1.2.0 開不起來版、1.3.0）"
Push-Location $repo
try {
  cargo build -q -p azu-update-tool 2>&1 | Out-Host
  if ($LASTEXITCODE -ne 0) { throw '編譯 azu-update-tool 失敗' }
  $tool = Join-Path $repo 'target\debug\azu-update-tool.exe'
  foreach ($v in @(@('1.0.0', $false), @('1.1.0', $false), @('1.2.0', $true), @('1.3.0', $false), @('1.0.5', $false))) {
    $env:AZU_DEMO_VERSION = $v[0]
    if ($v[1]) { $env:AZU_DEMO_CRASH = '1' } else { Remove-Item Env:AZU_DEMO_CRASH -ErrorAction SilentlyContinue }
    cargo build -q -p azu-update --features test-keys --example azu-update-demo 2>&1 | Out-Host
    if ($LASTEXITCODE -ne 0) { throw "編譯 $($v[0]) 失敗" }
    $d = Join-Path $bin $v[0]; New-Item -ItemType Directory -Force $d | Out-Null
    Copy-Item (Join-Path $repo 'target\debug\examples\azu-update-demo.exe') (Join-Path $d 'AzuDemo.exe') -Force
  }
} finally { Remove-Item Env:AZU_DEMO_VERSION, Env:AZU_DEMO_CRASH -ErrorAction SilentlyContinue; Pop-Location }
$hash = @{}; foreach ($v in '1.0.0', '1.1.0', '1.2.0', '1.3.0') { $hash[$v] = (Get-FileHash (Join-Path $bin "$v\AzuDemo.exe")).Hash }

"== 測試用金鑰（不是正式金鑰）"
$pub = (& $tool keygen --dir $key --id test-key).Split(' ')[1]
$env:AZU_DEMO_PUBLIC = $pub
$env:AZU_DEMO_SERVER = "http://127.0.0.1:$Port/"
$latest = Join-Path $srv 'test\demo\releases\latest\download'

function Publish([string]$ver, [string]$data, [switch]$NoSign) {
  $tag = "v$ver"; $stage = Join-Path $Root "stage-$ver"
  New-Item -ItemType Directory -Force (Join-Path $stage 'data') | Out-Null
  Copy-Item (Join-Path $bin "$ver\AzuDemo.exe") (Join-Path $stage 'AzuDemo.exe') -Force
  [IO.File]::WriteAllText((Join-Path $stage 'data\demo.txt'), $data)
  $dl = Join-Path $srv "test\demo\releases\download\$tag"; New-Item -ItemType Directory -Force $dl | Out-Null
  Copy-Item (Join-Path $stage 'AzuDemo.exe'), (Join-Path $stage 'data\demo.txt') $dl -Force
  $notes = Join-Path $stage 'notes.txt'; [IO.File]::WriteAllText($notes, "測試版 $ver")
  & $tool manifest --app AzuDemo --version $ver --repo test/demo --tag $tag --kind portable --notes $notes --root $stage --out $latest --server "http://127.0.0.1:$Port/" AzuDemo.exe data/demo.txt | Out-Null
  if ($LASTEXITCODE -ne 0) { throw "清單 $ver 失敗" }
  if (-not $NoSign) {
    & $tool sign --key (Join-Path $key 'azu-update-private.key') --in (Join-Path $latest 'azu-update.json') | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "簽 $ver 失敗" }
  }
}
$log = Join-Path $app 'demo-log.txt'
function Run-Update([int]$waitFor = 0, [string]$until = '') {
  $p = Start-Process -FilePath (Join-Path $app 'AzuDemo.exe') -ArgumentList '--update' -WorkingDirectory $app -PassThru -WindowStyle Hidden
  if (-not $p.WaitForExit(30000)) { Check $false "程式 30 秒內沒結束" }
  if ($until) {
    $deadline = (Get-Date).AddSeconds($waitFor); $seen = $false
    while ((Get-Date) -lt $deadline) { if ((Test-Path $log) -and (Get-Content $log -Raw -Encoding UTF8) -match $until) { $seen = $true; break }; Start-Sleep -Milliseconds 300 }
    if (-not $seen) {
      Check $false "$waitFor 秒內沒等到「$until」"
      "    紀錄："; if (Test-Path $log) { Get-Content $log -Encoding UTF8 | ForEach-Object { "      $_" } }
    }
  }
  # 等這一輪開出來的示範程式都結束，下一個情況才開始
  $end = (Get-Date).AddSeconds(15)
  while ((Get-Date) -lt $end -and @(Get-Process AzuDemo, MyDemo -ErrorAction SilentlyContinue | Where-Object { $_.Path -like "$Root*" }).Count) { Start-Sleep -Milliseconds 300 }
  Start-Sleep -Seconds 1
}
function Log-Text { if (Test-Path $log) { Get-Content $log -Raw -Encoding UTF8 } else { '' } }
function Reset-Log { Remove-Item $log -ErrorAction SilentlyContinue }

"== 伺服器 http://127.0.0.1:$Port/"
$server = Start-Process -FilePath python -ArgumentList '-m', 'http.server', $Port, '--bind', '127.0.0.1', '--directory', "`"$srv`"" -PassThru -WindowStyle Hidden
try {
  Start-Sleep -Seconds 2
  Copy-Item (Join-Path $bin '1.0.0\AzuDemo.exe') (Join-Path $app 'AzuDemo.exe')
  New-Item -ItemType Directory -Force (Join-Path $app 'data') | Out-Null
  [IO.File]::WriteAllText((Join-Path $app 'data\demo.txt'), 'data 1.0')

  "== 1. 正常更新 1.0.0 → 1.1.0（兩個檔案）"
  Publish '1.1.0' 'data 1.1'
  Reset-Log; Run-Update 60 'exit 1\.1\.0'
  $t = Log-Text
  Check ($t -match 'found 1\.1\.0 notes="測試版 1\.1\.0"') '先讀到更新內容'
  Check ($t -match 'start 1\.1\.0 Trial') '新版開起來，是試用中'
  Check ((Get-FileHash (Join-Path $app 'AzuDemo.exe')).Hash -eq $hash['1.1.0']) '程式換成 1.1.0'
  Check ((Get-Content (Join-Path $app 'data\demo.txt') -Raw) -eq 'data 1.1') '資料檔也換了'
  Check (-not (Get-Item (Join-Path $app 'AzuDemo.exe') -Stream Zone.Identifier -ErrorAction SilentlyContinue)) '新版沒有「從網路下載」標記（SmartScreen 不會因為這個擋）'
  Start-Sleep -Seconds 2
  Check (-not (Test-Path (Join-Path $app '.azu-update\backup'))) '開成功後備份刪掉了'
  Reset-Log
  Start-Process -FilePath (Join-Path $app 'AzuDemo.exe') -WorkingDirectory $app -Wait -WindowStyle Hidden
  Check ((Log-Text) -match 'start 1\.1\.0 None') '再開一次一切正常'
  Check (-not (Test-Path (Join-Path $app '.azu-update'))) '工作資料夾清乾淨'

  "== 2. 新版開不起來 → 自動換回 1.1.0"
  Publish '1.2.0' 'data 1.2'
  Reset-Log; Run-Update 120 'RolledBack'
  $t = Log-Text
  Check ($t -match 'crash 1\.2\.0') '1.2.0 開不起來'
  Check ($t -match 'start 1\.1\.0 RolledBack \{ version: "1\.2\.0", reason: "start" \}') '自動換回並告訴使用者'
  Check ((Get-FileHash (Join-Path $app 'AzuDemo.exe')).Hash -eq $hash['1.1.0']) '程式是 1.1.0'
  Check ((Get-Content (Join-Path $app 'data\demo.txt') -Raw) -eq 'data 1.1') '資料檔也換回'

  "== 3. 清單被改過（簽名不對）→ 不裝"
  Publish '1.3.0' 'data 1.3'
  $m = Join-Path $latest 'azu-update.json'; [IO.File]::WriteAllText($m, ([IO.File]::ReadAllText($m) -replace '測試版 1.3.0', '被改過'))
  Reset-Log; Run-Update
  Check ((Log-Text) -match 'check error Signature') '簽名不對就停'
  Check ((Get-FileHash (Join-Path $app 'AzuDemo.exe')).Hash -eq $hash['1.1.0']) '程式沒動'

  "== 4. 沒簽名 → 不裝"
  Publish '1.3.0' 'data 1.3' -NoSign
  Remove-Item (Join-Path $latest 'azu-update.json.sig') -ErrorAction SilentlyContinue
  Reset-Log; Run-Update
  Check ((Log-Text) -match 'check error (Signature|Network)') '少了簽名檔就停'

  "== 5. 舊版本（1.0.5 < 1.1.0）→ 不降級"
  Publish '1.0.5' 'data 1.0.5'
  Reset-Log; Run-Update
  Check ((Log-Text) -match 'no update') '比現在舊就當沒有更新'

  "== 6. 下載的檔案跟清單不符 → 不裝"
  Publish '1.3.0' 'data 1.3'
  Copy-Item (Join-Path $bin '1.0.0\AzuDemo.exe') (Join-Path $srv 'test\demo\releases\download\v1.3.0\AzuDemo.exe') -Force
  Reset-Log; Run-Update
  Check ((Log-Text) -match 'download error (BadFile|Network)') '雜湊或大小不符就停'
  Check ((Get-FileHash (Join-Path $app 'AzuDemo.exe')).Hash -eq $hash['1.1.0']) '程式沒動'

  "== 7. 資料檔被別的程式開著 → 換到一半停下、全部換回"
  Publish '1.3.0' 'data 1.3'
  $lock = [IO.File]::Open((Join-Path $app 'data\demo.txt'), 'Open', 'Read', 'Read')
  try { Reset-Log; Run-Update 60 'RolledBack' } finally { $lock.Close() }
  $t = Log-Text
  Check ($t -match 'reason: "locked:data/demo\.txt"') '說出是哪個檔案被鎖'
  Check ((Get-FileHash (Join-Path $app 'AzuDemo.exe')).Hash -eq $hash['1.1.0']) '程式換回 1.1.0'
  Check ((Get-Content (Join-Path $app 'data\demo.txt') -Raw) -eq 'data 1.1') '資料檔沒變'

  "== 8. 程式是唯讀 → 改成開下載頁"
  $exe = Get-Item (Join-Path $app 'AzuDemo.exe'); $exe.IsReadOnly = $true
  try { Reset-Log; Run-Update } finally { $exe.IsReadOnly = $false }
  Check ((Log-Text) -match 'download error NeedsManual \{ page: "http://127\.0\.0\.1:\d+/test/demo/releases/tag/v1\.3\.0" \}') '回報要手動下載，附下載頁'
  Check ((Get-FileHash (Join-Path $app 'AzuDemo.exe')).Hash -eq $hash['1.1.0']) '程式沒動'

  "== 9. 程式改過檔名（清單裡沒有這個名字）→ 改成開下載頁"
  Copy-Item (Join-Path $app 'AzuDemo.exe') (Join-Path $app 'MyDemo.exe')
  Reset-Log
  Start-Process -FilePath (Join-Path $app 'MyDemo.exe') -ArgumentList '--update' -WorkingDirectory $app -Wait -WindowStyle Hidden
  Check ((Log-Text) -match 'download error NeedsManual') '回報要手動下載'
  Check (-not (Test-Path (Join-Path $app '.azu-update\staged'))) '什麼都沒下載'
  Remove-Item (Join-Path $app 'MyDemo.exe')

  "== 10. 換到一半斷電（模擬：日誌停在 swapping、只換了程式）→ 下次開啟自動換回"
  Publish '1.3.0' 'data 1.3'
  Reset-Log; Run-Update 60 'exit 1\.3\.0'
  Check ((Get-FileHash (Join-Path $app 'AzuDemo.exe')).Hash -eq $hash['1.3.0']) '先正常更新到 1.3.0'
  $w = Join-Path $app '.azu-update'; New-Item -ItemType Directory -Force (Join-Path $w 'backup\data') | Out-Null
  Copy-Item (Join-Path $bin '1.1.0\AzuDemo.exe') (Join-Path $w 'backup\AzuDemo.exe')
  [IO.File]::WriteAllText((Join-Path $w 'backup\data\demo.txt'), 'data 1.1')
  $j = '{"app":"AzuDemo","from":"1.1.0","to":"1.3.0","state":"swapping","files":["AzuDemo.exe","data/demo.txt"],"existed":[true,true],"launches":0,"helper_pid":0,"reason":""}'
  [IO.File]::WriteAllText((Join-Path $w 'journal.json'), $j)
  Reset-Log
  Start-Process -FilePath (Join-Path $app 'AzuDemo.exe') -WorkingDirectory $app -WindowStyle Hidden
  $deadline = (Get-Date).AddSeconds(30)
  while ((Get-Date) -lt $deadline -and -not ((Log-Text) -match 'RolledBack')) { Start-Sleep -Milliseconds 300 }
  Start-Sleep -Seconds 5
  $t = Log-Text
  Check ($t -match 'start 1\.1\.0 RolledBack \{ version: "1\.3\.0", reason: "power" \}') '換回舊版並告訴使用者'
  Check ((Get-FileHash (Join-Path $app 'AzuDemo.exe')).Hash -eq $hash['1.1.0']) '程式是 1.1.0'
  Check ((Get-Content (Join-Path $app 'data\demo.txt') -Raw) -eq 'data 1.1') '資料檔是 1.1'
} finally {
  Stop-Process -Id $server.Id -Force -ErrorAction SilentlyContinue
  Get-Process AzuDemo -ErrorAction SilentlyContinue | Where-Object { $_.Path -like "$Root*" } | Stop-Process -Force
  Remove-Item Env:AZU_DEMO_PUBLIC, Env:AZU_DEMO_SERVER -ErrorAction SilentlyContinue
}
"結果：沒過 $fails 項（資料夾 $Root）"
exit $fails
