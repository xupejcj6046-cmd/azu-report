# 在編好的 exe 裡找建置電腦的路徑（UTF-8 和 UTF-16 都找）。找到就回傳 1。
param([Parameter(Mandatory)][string]$Exe, [string[]]$Also = @())
$bytes = [System.IO.File]::ReadAllBytes($Exe)
# 這個倉庫和它上兩層的資料夾（放各專案的地方）、CARGO_TARGET_DIR 和它的上一層
$repo = Split-Path $PSScriptRoot
$dirs = @($repo, (Split-Path (Split-Path $repo)))
if ($env:CARGO_TARGET_DIR) { $dirs += $env:CARGO_TARGET_DIR, (Split-Path $env:CARGO_TARGET_DIR) }
# exe 在 <輸出資料夾>\release\ 底下：輸出資料夾和它的上一層
$outDir = Split-Path (Split-Path (Resolve-Path $Exe).Path)
$dirs += $outDir, (Split-Path $outDir)
$dirs = $dirs | Where-Object { $_ -and $_.Length -gt 3 }
$needles = @($env:USERPROFILE, ($env:USERPROFILE -replace '\\','/'), ($env:USERPROFILE -replace '\\','\\'),
  "\Users\$env:USERNAME\", "/Users/$env:USERNAME/", '\.cargo\registry', '/.cargo/registry', '\.rustup\toolchains',
  $env:COMPUTERNAME) + $dirs + ($dirs | ForEach-Object { $_ -replace '\\','/' }) + $Also
$found = @()
foreach ($n in ($needles | Where-Object { $_ } | Select-Object -Unique)) {
  foreach ($enc in @([System.Text.Encoding]::UTF8, [System.Text.Encoding]::Unicode)) {
    $pat = $enc.GetBytes($n)
    $hit = $false
    for ($i = [Array]::IndexOf($bytes, $pat[0]); $i -ge 0 -and $i -le $bytes.Length - $pat.Length; $i = [Array]::IndexOf($bytes, $pat[0], $i + 1)) {
      $ok = $true
      for ($j = 1; $j -lt $pat.Length; $j++) { if ($bytes[$i + $j] -ne $pat[$j]) { $ok = $false; break } }
      if ($ok) { $hit = $true; break }
    }
    if ($hit) { $found += "$n ($($enc.WebName))" }
  }
}
if ($found.Count) { "找到建置路徑："; $found; exit 1 } else { "沒有建置路徑：$Exe（找了 $(($needles | Where-Object { $_ } | Select-Object -Unique).Count) 種字串）"; exit 0 }
