# 阿梓喵影錯誤回報的本機實測：只連本機伺服器（wrangler dev，127.0.0.1:8787），
# 用暫時的 LOCALAPPDATA 和 --no-config，不動 portable_config、不動使用者的設定。
param(
    [Parameter(Mandatory)][string]$Mpv,
    # 預設：scripts\build-tool.ps1 編出來的位置
    [string]$Tool = (Join-Path $(if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path (Split-Path $PSScriptRoot) 'target' }) 'release\azu-report.exe'),
    [string]$Root = (Join-Path ([IO.Path]::GetTempPath()) ('azuplay-e2e\' + (Get-Date -Format 'yyyyMMdd-HHmmss')))
)
$ErrorActionPreference = 'Stop'
$lua = Join-Path $PSScriptRoot 'azu-report.lua'
New-Item -ItemType Directory -Force (Join-Path $Root 'azu') | Out-Null
Copy-Item $Tool (Join-Path $Root 'azu\azu-report.exe')
$env:LOCALAPPDATA = Join-Path $Root 'local'
$env:AZU_REPORT_ENDPOINT = 'http://127.0.0.1:8787/v1/report'
$state = Join-Path $env:LOCALAPPDATA 'AzuMeowPlay\azu-report'
$toolCopy = Join-Path $Root 'azu\azu-report.exe'
$opts = "azu-report-tool=$toolCopy,azu-report-log_dir=$(Join-Path $Root 'azu\logs')"
$common = @('--no-config', '--load-scripts=no', '--osc=no', '--ytdl=no', '--vo=null', '--ao=null', "--script=$lua", "--script-opts=$opts")
$fail = 0
function Check($ok, $text) { if ($ok) { "  過：$text" } else { "  沒過：$text"; $script:fail++ } }
# 本機伺服器（wrangler dev 的本機 D1）實際收到幾份
function ServerTotal {
    Push-Location (Join-Path (Split-Path $PSScriptRoot) 'worker')
    try {
        # 經過 cmd 把 npm 的提示（stderr）丟掉，不讓 PowerShell 當成錯誤
        $out = & cmd.exe /d /c 'npx wrangler d1 execute azu-report --local --json --command "SELECT COALESCE(SUM(n),0) AS t FROM agg" 2>nul'
        [int](($out -join "`n" | ConvertFrom-Json)[0].results[0].t)
    } finally { Pop-Location }
}
function Count($dir, $filter = '*') { @(Get-ChildItem -LiteralPath $dir -Filter $filter -File -ErrorAction SilentlyContinue).Count }
function WaitTool { Start-Sleep -Milliseconds 500; Get-Process azu-report -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $toolCopy } | Wait-Process -Timeout 30 -ErrorAction SilentlyContinue }

"1. 預設是「每次問我」，改成自動傳送"
$p = Start-Process $toolCopy -ArgumentList 'get-mode' -PassThru -Wait
Check ((Get-Content (Join-Path $state 'mode.txt')) -eq 'ask') '沒設定過時是 ask'
Start-Process $toolCopy -ArgumentList 'mode', 'auto' -Wait
Start-Process $toolCopy -ArgumentList 'get-mode' -Wait
Check ((Get-Content (Join-Path $state 'mode.txt')) -eq 'auto') '改成 auto'

"2. 打開不存在的檔案：寫紀錄、寫待處理記錄，正常關閉後記號檔刪掉"
& $Mpv @common (Join-Path $Root 'no-such-file.mkv') | Out-Null
WaitTool
$pending = Join-Path $state 'pending'
Check ((Count $pending '*.pending') -ge 1) "有待處理記錄（$(Count $pending '*.pending') 份）"
$text = (Get-ChildItem $pending -Filter *.pending | ForEach-Object { Get-Content -Raw $_.FullName }) -join "`n"
Check ($text -match 'code=E2001' -and $text -notmatch 'no-such-file') '有 E2001，記錄裡沒有檔名'
Check ((Count (Join-Path $Root 'azu\logs') 'azumeowplay-*.log') -ge 1) '有輪替紀錄檔'
$log = (Get-ChildItem (Join-Path $Root 'azu\logs') -Filter 'azumeowplay-*.log' | ForEach-Object { Get-Content -Raw $_.FullName }) -join "`n"
Check ($log -notmatch '\] azu-report:') '紀錄沒有收這支腳本自己的訊息'
$orphans = @(Get-ChildItem (Join-Path $state 'run') -Filter 'run-*.marker' -ErrorAction SilentlyContinue | Where-Object { -not (Test-Path ($_.FullName -replace '\.marker$', '.stopped')) }).Count
Check ($orphans -eq 0) '正常關閉後沒有「沒標正常結束」的記號檔'

"3. 下次開啟：自動傳送上次的錯誤（本機伺服器回 204）"
$t0 = ServerTotal
& $Mpv @common 'av://lavfi:testsrc=duration=1' | Out-Null
WaitTool
Check ((Count $pending '*.pending') -eq 0 -and (Count $pending '*.processing') -eq 0) '待處理記錄處理完'
Check ((Count (Join-Path $state 'queue')) -eq 0) '排隊清空（已送出）'
$t1 = ServerTotal
Check ($t1 -gt $t0) "本機伺服器有收到（$t0 → $t1）"
$last = Get-Content -Raw (Join-Path $state 'last.json') -ErrorAction SilentlyContinue
Check ($last -match '"app":"AzuMeowPlay"' -and $last -match '"version":"0\.42\.0-azu1"') "上次送出的內容：$last"
Check ($last -notmatch 'abnormal_exit') '正常關閉沒被當成非正常結束'

"4. 強制結束 mpv：留下記號檔，下次開啟算「非正常結束」"
$m = Start-Process $Mpv -ArgumentList ($common + @('av://lavfi:testsrc=duration=60')) -PassThru
Start-Sleep -Seconds 4
WaitTool
Check ((Count (Join-Path $state 'run') 'run-*.marker') -eq 1) '播放中有記號檔'
Stop-Process -Id $m.Id -Force
Start-Sleep -Seconds 1
Check ((Count (Join-Path $state 'run') 'run-*.marker') -eq 1) '強制結束後記號檔還在'
& $Mpv @common 'av://lavfi:testsrc=duration=1' | Out-Null
WaitTool
$last = Get-Content -Raw (Join-Path $state 'last.json') -ErrorAction SilentlyContinue
Check ($last -match '"kind":"abnormal_exit"') "送出非正常結束：$last"
Check ((Count (Join-Path $state 'run') 'run-*.marker') -eq 0) '處理完後沒有殘留記號檔'

"5. 改成不要傳送：排隊和待處理記錄一起清掉"
New-Item -ItemType Directory -Force (Join-Path $state 'queue') | Out-Null
Set-Content (Join-Path $state 'queue\x.json') '{}'
Set-Content (Join-Path $pending 'x.pending') "azu-report-pending 1`nkind=error`ncode=E2004`nversion=0.42.0-azu1`nlocation=vo`n---`n"
Start-Process $toolCopy -ArgumentList 'mode', 'never' -Wait
Check ((Count (Join-Path $state 'queue')) -eq 0 -and (Count $pending) -eq 0) '清掉了'

"6. 工具拒絕不是 mpv 的程序和格式不對的版本"
$r = Start-Process $toolCopy -ArgumentList 'start', $PID, '0.42.0-azu1' -PassThru -Wait
Check ($r.ExitCode -eq 2) "別的程序回 2（實際 $($r.ExitCode)）"
$r = Start-Process $toolCopy -ArgumentList 'start', '1234', 'C:\Users\x' -PassThru -Wait
Check ($r.ExitCode -eq 1) "版本格式不對回 1（實際 $($r.ExitCode)）"

"結果：沒過 $fail 項（資料夾 $Root）"
exit $fail
