# 印出要放進 RUSTFLAGS 的參數：把建置電腦的路徑換掉，exe 裡不留使用者路徑。
#   $env:RUSTFLAGS = (& .\remap-flags.ps1 -ProjectDir C:\src\某程式 -Name 某程式)
# 注意：設了 RUSTFLAGS 環境變數，cargo 就不讀 .cargo\config.toml 裡的 rustflags，
# 所以這裡會把專案（和上層資料夾）config.toml 裡 Windows 用的 rustflags 一起帶上，
# 例如阿梓喵清的 /STACK:8000000（少了它主執行緒會堆疊溢位）。
# -C：改印 C／C++ 編譯器（MSVC cl）用的 CFLAGS。C 程式庫的 assert 會把 __FILE__ 存進 exe，
#     Rust 的 --remap-path-prefix 管不到，要用 /d1trimfile 把前面的路徑剪掉。
param([Parameter(Mandatory)][string]$ProjectDir, [Parameter(Mandatory)][string]$Name, [string]$Extra = '', [switch]$C)
$project = (Resolve-Path $ProjectDir).Path
$cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $env:USERPROFILE '.cargo' }
$rustupHome = if ($env:RUSTUP_HOME) { $env:RUSTUP_HOME } else { Join-Path $env:USERPROFILE '.rustup' }
$azuReport = Split-Path $PSScriptRoot

if ($C) {
  $trim = @()
  $trim += (Join-Path $cargoHome 'registry\src') + '\'
  $trim += (Join-Path $cargoHome 'git\checkouts') + '\'
  # 專案路徑不放：可能是中文，CMake 吃到非 ASCII 的旗標會失敗；C 原始碼都在套件快取裡
  if ($env:CARGO_TARGET_DIR) { $trim += $env:CARGO_TARGET_DIR.TrimEnd('\') + '\' }
  $trim += $env:USERPROFILE + '\'
  foreach ($t in $trim) { if ($t -match ' ' -or $t -match '[^\x00-\x7F]') { throw "路徑有空白或非英文字，不能放進 CFLAGS：$t" } }
  return (($trim | ForEach-Object { "/d1trimfile:$_" }) -join ' ')
}

# 後面的對應優先（rustc 用最後一個符合的），所以範圍小的放後面。
$flags = @("--remap-path-prefix=$env:USERPROFILE=~")
if ($env:CARGO_TARGET_DIR) { $flags += "--remap-path-prefix=$env:CARGO_TARGET_DIR=target" }
$flags += @(
  "--remap-path-prefix=$rustupHome=rustup",
  "--remap-path-prefix=$cargoHome=cargo",
  "--remap-path-prefix=$azuReport=azu-report",
  "--remap-path-prefix=$project=$Name",
  "-Clink-arg=/PDBALTPATH:%_PDB%"
)

# 專案和上層資料夾的 .cargo\config.toml：[build]、[target.x86_64-pc-windows-msvc]、
# [target.'cfg(windows)'] 這類會套到 Windows 的 rustflags（可跨好幾行）。
# 看到 rustflags 卻讀不懂就停下來，不要默默少掉參數（喵清少了 /STACK 會閃退）。
function Read-ConfigRustflags([string]$file) {
  $out = @(); $section = ''; $collect = $null
  foreach ($line in Get-Content -LiteralPath $file -Encoding UTF8) {
    $t = ($line -replace '#.*$', '').Trim()
    if ($null -ne $collect) {
      $collect += ' ' + $t
      if ($t -match '\]') { $out += Get-Flags $collect $file; $collect = $null }
      continue
    }
    if ($t -match '^\[(.+)\]$') { $section = $Matches[1].Trim(); continue }
    if ($t -notmatch '^rustflags\s*=') { continue }
    $cfgExpr = if ($section -match "^target\.['""]cfg\((.*)\)['""]$") { $Matches[1] } else { '' }
    $applies = $section -eq 'build' -or $section -eq 'target.x86_64-pc-windows-msvc' -or
      ($cfgExpr -match 'windows' -and $cfgExpr -notmatch 'not\(\s*windows')
    if (-not $applies) {
      if ($section -match '^target\.' -and $section -notmatch 'linux|apple|darwin|android|aarch64|gnu|musl|wasm|unix|not\(\s*windows') {
        throw "看不懂這段 rustflags 會不會套到 Windows：[$section]（$file）"
      }
      continue
    }
    $v = ($t -replace '^rustflags\s*=\s*', '')
    if ($v -match '^\[' -and $v -notmatch '\]') { $collect = $v; continue }
    $out += Get-Flags $v $file
  }
  if ($null -ne $collect) { throw "rustflags 沒有收尾的 ]：$file" }
  $out
}
function Get-Flags([string]$v, [string]$file) {
  if ($v -notmatch '^\[(.*)\]$') { throw "rustflags 不是陣列，讀不懂：$v（$file）" }
  [regex]::Matches($Matches[1], '"([^"]*)"') | ForEach-Object { $_.Groups[1].Value }
}
$dir = $project
while ($dir) {
  $cfg = Join-Path $dir '.cargo\config.toml'
  if (Test-Path -LiteralPath $cfg) { $flags += Read-ConfigRustflags $cfg }
  $parent = Split-Path $dir
  if ($parent -eq $dir) { break }
  $dir = $parent
}
if ($Extra) { $flags += $Extra }
# RUSTFLAGS 用空白分隔，路徑裡不能有空白。
foreach ($f in $flags) { if ($f -match ' ') { throw "路徑有空白，不能放進 RUSTFLAGS：$f" } }
$flags -join ' '
