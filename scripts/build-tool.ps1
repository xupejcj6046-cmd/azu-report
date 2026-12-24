# 編 azu-report.exe（阿梓喵影用），換掉建置路徑後檢查。
# cargo 把進度印到 stderr，PowerShell 5.1 的 Stop 會把它當錯誤；改看 exit code
$ErrorActionPreference = 'Continue'
$root = Split-Path $PSScriptRoot
# 編譯產物放 CARGO_TARGET_DIR（沒設就是倉庫的 target）；路徑有中文時 CMake 可能失敗，請設到英文路徑
if (-not $env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR = Join-Path $root 'target' }
$env:RUSTFLAGS = & "$PSScriptRoot\remap-flags.ps1" -ProjectDir $root -Name azu-report
Push-Location $root
try { cargo build --release -p azu-report-tool 2>&1 | ForEach-Object { "$_" }; if ($LASTEXITCODE) { exit $LASTEXITCODE } } finally { Pop-Location }
& "$PSScriptRoot\check-build-paths.ps1" -Exe (Join-Path $env:CARGO_TARGET_DIR 'release\azu-report.exe')
exit $LASTEXITCODE
