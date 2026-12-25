# Rust 程式（喵清、喵圖、喵截）的錯誤回報本機實測。只連本機伺服器（wrangler dev，127.0.0.1:8787），
# 用暫時的 LOCALAPPDATA；程式自己的設定和快取用 -ExtraEnv 指到暫時資料夾，不動使用者的設定。
#   -Exe        要測的 exe（會複製到暫時資料夾再跑）
#   -App        英文名（AzuMeowClean 等），-Name 中文名（預覽視窗標題）
#   -ExtraEnv   'NAME=VALUE' 陣列，值裡的 {root} 換成暫時資料夾
#   -Shot       預覽視窗截圖存到哪
param(
    [Parameter(Mandatory)][string]$Exe,
    [Parameter(Mandatory)][string]$App,
    [Parameter(Mandatory)][string]$Name,
    [string[]]$ExtraEnv = @(),
    [string]$Shot = '',
    # 只能開一份的程式（例如喵截）：第 4 步改測第二份會自己結束
    [switch]$SingleInstance,
    # 按關閉只縮到系統匣的程式（例如喵截）：「正常關閉」改用登出的方式（WM_ENDSESSION），
    # 之後程序還在就像 Windows 登出一樣結束它
    [switch]$TrayApp,
    [string]$Root = (Join-Path ([IO.Path]::GetTempPath()) ('azu-e2e\' + (Get-Date -Format 'yyyyMMdd-HHmmss')))
)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing
Add-Type @"
using System;
using System.Runtime.InteropServices;
using System.Text;
public static class AzuE2E {
  public delegate bool EnumProc(IntPtr h, IntPtr l);
  [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc f, IntPtr l);
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32.dll")] public static extern bool IsWindow(IntPtr h);
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern int GetWindowText(IntPtr h, StringBuilder s, int n);
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr h, IntPtr hdc, uint flags);
  [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
  [DllImport("user32.dll")] public static extern IntPtr GetDlgItem(IntPtr h, int id);
  [DllImport("user32.dll")] public static extern IntPtr SendMessage(IntPtr h, uint m, IntPtr w, IntPtr l);
  [DllImport("user32.dll")] public static extern bool PostMessage(IntPtr h, uint m, IntPtr w, IntPtr l);
  [DllImport("user32.dll")] public static extern IntPtr SendMessageTimeout(IntPtr h, uint m, IntPtr w, IntPtr l, uint flags, uint ms, out IntPtr r);
  [StructLayout(LayoutKind.Sequential)] public struct RECT { public int L, T, R, B; }
  // 像 Windows 登出一樣：對這個程序的每個頂層視窗（含隱藏的）送 WM_QUERYENDSESSION、WM_ENDSESSION
  public static int EndSession(uint pid) {
    var list = new System.Collections.Generic.List<IntPtr>();
    EnumWindows((h, l) => { uint p; GetWindowThreadProcessId(h, out p); if (p == pid) list.Add(h); return true; }, IntPtr.Zero);
    IntPtr r; var logoff = new IntPtr(unchecked((int)0x80000000));
    foreach (var h in list) SendMessageTimeout(h, 0x11, IntPtr.Zero, logoff, 2, 5000, out r);
    foreach (var h in list) SendMessageTimeout(h, 0x16, new IntPtr(1), logoff, 2, 5000, out r);
    return list.Count;
  }
  public static IntPtr FindExcept(uint pid, string exclude) {
    IntPtr found = IntPtr.Zero;
    EnumWindows((h, l) => { uint p; GetWindowThreadProcessId(h, out p);
      if (p != pid || !IsWindowVisible(h)) return true;
      var sb = new StringBuilder(512); GetWindowText(h, sb, 512); var t = sb.ToString();
      if (t.Length > 0 && !t.Contains(exclude)) { found = h; return false; }
      return true; }, IntPtr.Zero);
    return found;
  }
  public static string Visible(uint pid) {
    var o = new System.Collections.Generic.List<string>();
    EnumWindows((h, l) => { uint p; GetWindowThreadProcessId(h, out p);
      if (p == pid && IsWindowVisible(h)) { var sb = new StringBuilder(256); GetWindowText(h, sb, 256); o.Add("「" + sb + "」"); }
      return true; }, IntPtr.Zero);
    return string.Join(" ", o);
  }
  public static IntPtr Find(uint pid, string title, bool exact) {
    IntPtr found = IntPtr.Zero;
    EnumWindows((h, l) => {
      uint p; GetWindowThreadProcessId(h, out p);
      if (p != pid || !IsWindowVisible(h)) return true;
      var sb = new StringBuilder(512); GetWindowText(h, sb, 512);
      var t = sb.ToString();
      if (t.Length > 0 && (exact ? t == title : (title == "" || t.Contains(title)))) { found = h; return false; }
      return true; }, IntPtr.Zero);
    return found;
  }
}
"@
[AzuE2E]::SetProcessDPIAware() | Out-Null

New-Item -ItemType Directory -Force $Root | Out-Null
$exeCopy = Join-Path $Root (Split-Path $Exe -Leaf)
Copy-Item $Exe $exeCopy
$env:LOCALAPPDATA = Join-Path $Root 'local'
New-Item -ItemType Directory -Force $env:LOCALAPPDATA | Out-Null
$env:AZU_REPORT_ENDPOINT = 'http://127.0.0.1:8787/v1/report'
foreach ($kv in $ExtraEnv) {
    $k, $v = $kv -split '=', 2
    $v = $v -replace '\{root\}', $Root
    New-Item -ItemType Directory -Force $v -ErrorAction SilentlyContinue | Out-Null
    Set-Item "env:$k" $v
}
$state = Join-Path $env:LOCALAPPDATA "$App\azu-report"
$fail = 0
# 本機伺服器（wrangler dev 的本機 D1）實際收到幾份：用前後相減判斷有沒有真的送到
function ServerTotal {
    Push-Location (Join-Path (Split-Path $PSScriptRoot) 'worker')
    try {
        # 經過 cmd 把 npm 的提示（stderr）丟掉，不讓 PowerShell 當成錯誤
        $out = & cmd.exe /d /c 'npx wrangler d1 execute azu-report --local --json --command "SELECT COALESCE(SUM(n),0) AS t FROM agg" 2>nul'
        [int](($out -join "`n" | ConvertFrom-Json)[0].results[0].t)
    } finally { Pop-Location }
}
# 等伺服器的份數變成 $want（最多 20 秒）。本機 wrangler 偶爾一筆要十幾秒才回，
# 程式還在等回應時就去數會數到舊的；仍然要剛好等於 $want 才算過。
function WaitTotal([int]$want) {
    $t = ServerTotal
    for ($i = 0; $i -lt 10 -and $t -ne $want; $i++) { Start-Sleep -Seconds 2; $t = ServerTotal }
    $t
}
function Check($ok, $text) { if ($ok) { "  過：$text" } else { "  沒過：$text"; $script:fail++ } }
function Count($dir, $filter = '*') { @(Get-ChildItem -LiteralPath $dir -Filter $filter -File -ErrorAction SilentlyContinue).Count }
function SetMode($m) { New-Item -ItemType Directory -Force $state | Out-Null; [IO.File]::WriteAllText((Join-Path $state 'consent.json'), "{`"mode`":`"$m`"}") }
function MainWindow($p) {
    for ($i = 0; $i -lt 60; $i++) {
        $h = [AzuE2E]::Find([uint32]$p.Id, '', $false)
        if ($h -ne [IntPtr]::Zero -and -not (WindowTitle $h).Contains('錯誤回報')) { return $h }
        Start-Sleep -Milliseconds 500
    }
    [IntPtr]::Zero
}
function WindowTitle($h) { $sb = New-Object System.Text.StringBuilder 512; [AzuE2E]::GetWindowText($h, $sb, 512) | Out-Null; $sb.ToString() }
function CloseNormally($p) {
    if ($TrayApp) {
        [AzuE2E]::EndSession([uint32]$p.Id) | Out-Null
        if (-not $p.WaitForExit(5000)) { Stop-Process -Id $p.Id -Force; $p.WaitForExit(5000) | Out-Null }
        return $true
    }
    $h = MainWindow $p
    if ($h -ne [IntPtr]::Zero) { [AzuE2E]::PostMessage($h, 0x10, [IntPtr]::Zero, [IntPtr]::Zero) | Out-Null }  # WM_CLOSE
    if (-not $p.WaitForExit(20000)) { Stop-Process -Id $p.Id -Force; return $false }
    $true
}
function Markers { Count (Join-Path $state 'run') 'run-*.marker' }
function Run([hashtable]$envs = @{}) {
    foreach ($k in $envs.Keys) { Set-Item "env:$k" $envs[$k] }
    $p = Start-Process $exeCopy -PassThru
    foreach ($k in $envs.Keys) { Remove-Item "env:$k" }
    $p
}

"== $Name：exe 裡的建置路徑"
& (Join-Path $PSScriptRoot 'check-build-paths.ps1') -Exe $Exe | ForEach-Object { "  $_" }
Check ($LASTEXITCODE -eq 0) '沒有建置電腦的路徑'

"== 1. 啟動時閃退（AZU_REPORT_SELFTEST=panic-main）：只寫檔"
$p = Run @{ AZU_REPORT_SELFTEST = 'panic-main' }
$p.WaitForExit(30000) | Out-Null
Check ($p.ExitCode -ne 0) "程式結束代碼不是 0（$($p.ExitCode)）"
Check ((Count (Join-Path $state 'pending') '*.pending') -ge 1) '有待處理記錄'
Check ((Markers) -eq 1) '留下記號檔'
Check ((Count (Join-Path $state 'queue')) -eq 0) '沒有自己上傳（攔截器只寫檔）'

"== 2. 下次開啟：預覽視窗（每次問我），按「傳送」"
$t0 = ServerTotal
$p = Run
$dlg = [IntPtr]::Zero
for ($i = 0; $i -lt 40 -and $dlg -eq [IntPtr]::Zero; $i++) { Start-Sleep -Milliseconds 500; $dlg = [AzuE2E]::Find([uint32]$p.Id, "$Name － 錯誤回報", $true) }
Check ($dlg -ne [IntPtr]::Zero) '跳出預覽視窗'
if ($dlg -ne [IntPtr]::Zero) {
    Start-Sleep -Milliseconds 700
    if ($Shot) {
        $r = New-Object AzuE2E+RECT; [AzuE2E]::GetWindowRect($dlg, [ref]$r) | Out-Null
        $bmp = New-Object System.Drawing.Bitmap ($r.R - $r.L), ($r.B - $r.T)
        $g = [System.Drawing.Graphics]::FromImage($bmp); $hdc = $g.GetHdc()
        [AzuE2E]::PrintWindow($dlg, $hdc, 2) | Out-Null
        $g.ReleaseHdc($hdc); $g.Dispose(); $bmp.Save($Shot, [System.Drawing.Imaging.ImageFormat]::Png); $bmp.Dispose()
        "  截圖：$Shot"
    }
    $send = [AzuE2E]::GetDlgItem($dlg, 1)
    [AzuE2E]::SendMessage($send, 0xF5, [IntPtr]::Zero, [IntPtr]::Zero) | Out-Null  # BM_CLICK 傳送
}
Start-Sleep -Seconds 4
$last = Get-Content -Raw -Encoding UTF8 (Join-Path $state 'last.json') -ErrorAction SilentlyContinue
Check ($last -match '"kind":"panic"' -and $last -match "`"app`":`"$App`"") "送出閃退：$last"
Check ($last -notmatch 'Users|\\\\|專案|build') '送出的內容沒有路徑'
Check ((Count (Join-Path $state 'queue')) -eq 0) '排隊清空'
$t1 = WaitTotal ($t0 + 1)
Check ($t1 -eq $t0 + 1) "本機伺服器收到 1 份（$t0 → $t1）"
Check ((Markers) -eq 1) '處理完只剩這次的記號檔'
Check (CloseNormally $p) '按關閉後正常結束'
Check ((Markers) -eq 0) '正常結束後記號檔刪掉'

"== 3. 強制結束：下次開啟算非正常結束（改成自動傳送）"
SetMode 'auto'
$p = Run
MainWindow $p | Out-Null
Start-Sleep -Seconds 3
Stop-Process -Id $p.Id -Force
Start-Sleep -Seconds 1
Check ((Markers) -eq 1) '記號檔還在'
$p = Run
MainWindow $p | Out-Null
Start-Sleep -Seconds 5
$last = Get-Content -Raw -Encoding UTF8 (Join-Path $state 'last.json') -ErrorAction SilentlyContinue
Check ($last -match '"kind":"abnormal_exit"') "自動送出非正常結束：$last"
$t2 = WaitTotal ($t1 + 1)
Check ($t2 -eq $t1 + 1) "本機伺服器又收到 1 份（$t1 → $t2）"
Check (-not [AzuE2E]::Find([uint32]$p.Id, "$Name － 錯誤回報", $true).ToInt64()) '自動傳送時不跳視窗'

if ($SingleInstance) {
    "== 4. 只能開一份的程式：第二份交給第一份後自己結束，不留記號、不動第一份的記號"
    $p2 = Run
    Check ($p2.WaitForExit(20000)) '第二份自己結束'
    Start-Sleep -Seconds 1
    Check ((Markers) -eq 1) '只剩第一份的記號檔'
    Check (-not $p.HasExited) '第一份還在跑'
    Check (CloseNormally $p) '第一份正常關閉'
    Check ((Markers) -eq 0) '關閉後沒有記號檔'
} else {
    "== 4. 同時開兩份，各自的記號檔互不影響"
    $p2 = Run
    MainWindow $p2 | Out-Null
    Start-Sleep -Seconds 3
    Check ((Markers) -eq 2) '兩份各一個記號檔'
    Check (CloseNormally $p2) '第二份正常關閉'
    Check ((Markers) -eq 1) '只刪自己的記號檔'
    Check (CloseNormally $p) '第一份正常關閉'
    Check ((Markers) -eq 0) '全部關閉後沒有記號檔'
}

"== 5. 複製到別的帳號（另一個 LOCALAPPDATA）：預設每次問，不會自動傳"
$other = Join-Path $Root 'other-account'
New-Item -ItemType Directory -Force $other | Out-Null
$env:LOCALAPPDATA = $other
$p = Run @{ AZU_REPORT_SELFTEST = 'panic-main' }
$p.WaitForExit(30000) | Out-Null
$p = Run
$dlg = [IntPtr]::Zero
for ($i = 0; $i -lt 40 -and $dlg -eq [IntPtr]::Zero; $i++) { Start-Sleep -Milliseconds 500; $dlg = [AzuE2E]::Find([uint32]$p.Id, "$Name － 錯誤回報", $true) }
Check ($dlg -ne [IntPtr]::Zero) '另一個帳號是「每次問我」，有跳出詢問'
if ($dlg -ne [IntPtr]::Zero) { [AzuE2E]::SendMessage([AzuE2E]::GetDlgItem($dlg, 2), 0xF5, [IntPtr]::Zero, [IntPtr]::Zero) | Out-Null }  # 不要
Start-Sleep -Seconds 2
$t3 = ServerTotal
Check ($t3 -eq $t2) "按「不要」伺服器沒收到（$t2 → $t3）"
Check ((Count (Join-Path $other "$App\azu-report\queue")) -eq 0) '按「不要」也沒有排隊'
CloseNormally $p | Out-Null

"== 6. 預覽視窗開著時關掉程式：程式要結束，沒回答的報告下次開啟再問"
# 第 5 段已經對同一份報告按過「不要」（當天不再問），換一個全新的帳號資料夾
$third = Join-Path $Root 'third-account'
New-Item -ItemType Directory -Force $third | Out-Null
$env:LOCALAPPDATA = $third
$otherState = Join-Path $third "$App\azu-report"
$p = Run @{ AZU_REPORT_SELFTEST = 'panic-main' }
$p.WaitForExit(30000) | Out-Null
$p = Run
$dlg = [IntPtr]::Zero
for ($i = 0; $i -lt 40 -and $dlg -eq [IntPtr]::Zero; $i++) { Start-Sleep -Milliseconds 500; $dlg = [AzuE2E]::Find([uint32]$p.Id, "$Name － 錯誤回報", $true) }
Check ($dlg -ne [IntPtr]::Zero) '跳出預覽視窗'
if ($TrayApp) {
    [AzuE2E]::EndSession([uint32]$p.Id) | Out-Null
    $ended = $p.WaitForExit(10000)
} else {
    # 剛開好時可能先有別的暫時視窗：每秒找一次目前的主視窗送 WM_CLOSE，像使用者再按一次關閉
    $ended = $false
    for ($i = 0; $i -lt 20 -and -not $ended; $i++) {
        $h = [AzuE2E]::FindExcept([uint32]$p.Id, '錯誤回報')
        if ($h -ne [IntPtr]::Zero) { [AzuE2E]::PostMessage($h, 0x10, [IntPtr]::Zero, [IntPtr]::Zero) | Out-Null }  # WM_CLOSE
        $ended = $p.WaitForExit(1000)
    }
}
Check $ended '預覽視窗還開著，程式照樣結束'
if (-not $ended) {
    "  還開著的視窗：主視窗「$(if ($h) { WindowTitle $h })」存在=$([AzuE2E]::IsWindow($h))，預覽視窗存在=$([AzuE2E]::IsWindow($dlg))，記號檔 $(Count (Join-Path $otherState 'run') 'run-*.marker') 個，執行緒 $((Get-Process -Id $p.Id).Threads.Count) 條，看得到的視窗：$([AzuE2E]::Visible([uint32]$p.Id))"
    Stop-Process -Id $p.Id -Force; $p.WaitForExit(5000) | Out-Null
}
Check ((Count (Join-Path $otherState 'run') 'run-*.marker') -eq 0) '是正常結束（記號檔刪掉，不是閃退）'
Check (Test-Path -LiteralPath (Join-Path $otherState 'pending\asking.json')) '沒回答的報告留著'
$p = Run
$dlg = [IntPtr]::Zero
for ($i = 0; $i -lt 40 -and $dlg -eq [IntPtr]::Zero; $i++) { Start-Sleep -Milliseconds 500; $dlg = [AzuE2E]::Find([uint32]$p.Id, "$Name － 錯誤回報", $true) }
Check ($dlg -ne [IntPtr]::Zero) '下次開啟再問一次'
if ($dlg -ne [IntPtr]::Zero) { [AzuE2E]::SendMessage([AzuE2E]::GetDlgItem($dlg, 2), 0xF5, [IntPtr]::Zero, [IntPtr]::Zero) | Out-Null }  # 不要
Start-Sleep -Seconds 2
Check (-not (Test-Path -LiteralPath (Join-Path $otherState 'pending\asking.json'))) '回答後清掉'
CloseNormally $p | Out-Null

"結果：$Name 沒過 $fail 項（資料夾 $Root）"
exit $fail
