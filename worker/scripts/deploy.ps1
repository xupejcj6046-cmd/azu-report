# 部署錯誤回報伺服器（Cloudflare Worker＋D1）。先用要放伺服器的帳號 `npx wrangler login`，
# 再在 worker 資料夾執行：  powershell -File scripts\deploy.ps1
# 帳號裡有好幾個 Cloudflare 帳戶時加 -AccountId <帳戶 ID>。
# 會做：確認登入的帳號 → 跑測試 → 沒有 D1 就建 azu-report → 把 database_id 寫進 wrangler.jsonc
#       → 套用資料表 → 部署 → 用壞資料試打一次（不會寫進資料庫）→ 印出網址。
param([string]$AccountId = '')
$ErrorActionPreference = 'Stop'
Set-Location (Split-Path $PSScriptRoot)
if ($AccountId) { $env:CLOUDFLARE_ACCOUNT_ID = $AccountId }
# 不經過 npx：PowerShell 版的 npx.ps1 會把參數吃掉，wrangler 只會印說明（2026-12-24 實際部署時遇到）
function Wrangler { & (Join-Path $PWD 'node_modules\.bin\wrangler.cmd') @args; if ($LASTEXITCODE) { throw "wrangler $($args -join ' ') 失敗（$LASTEXITCODE）" } }

"== 1. 目前登入的帳號"
Wrangler whoami
$ok = Read-Host '要部署到上面這個帳號嗎？輸入 y 繼續'
if ($ok -ne 'y') { '沒有部署。'; exit 1 }

"== 2. 跑測試"
& (Join-Path $PWD 'node_modules\.bin\vitest.cmd') run
if ($LASTEXITCODE) { throw '測試沒過，不部署。' }

"== 3. D1 資料庫 azu-report"
$list = (Wrangler d1 list --json) -join "`n" | ConvertFrom-Json
$db = $list | Where-Object { $_.name -eq 'azu-report' } | Select-Object -First 1
if (-not $db) {
  Wrangler d1 create azu-report --location apac | Out-Host
  $db = ((Wrangler d1 list --json) -join "`n" | ConvertFrom-Json) | Where-Object { $_.name -eq 'azu-report' } | Select-Object -First 1
}
if (-not $db.uuid) { throw '找不到 azu-report 的 database_id。' }
"  database_id：$($db.uuid)"
$cfg = Get-Content -Raw -Encoding UTF8 wrangler.jsonc
$new = $cfg -replace '("database_name": "azu-report", "database_id": ")[0-9a-f-]{36}(")', "`${1}$($db.uuid)`${2}"
if ($new -notmatch [regex]::Escape($db.uuid)) { throw 'wrangler.jsonc 的 database_id 改不了，請手動填。' }
[System.IO.File]::WriteAllText((Resolve-Path wrangler.jsonc), $new, (New-Object System.Text.UTF8Encoding $false))

"== 4. 套用資料表"
Wrangler d1 migrations apply azu-report --remote

"== 5. 部署"
$out = (Wrangler deploy) -join "`n"
$out | Out-Host
$url = [regex]::Match($out, 'https://azu-report\.[a-z0-9-]+\.workers\.dev').Value
if (-not $url) { throw '部署輸出裡找不到 workers.dev 網址。' }

"== 6. 試打（壞資料，不會寫進資料庫）"
$get = try { (Invoke-WebRequest "$url/v1/report" -Method Get -UseBasicParsing).StatusCode } catch { [int]$_.Exception.Response.StatusCode }
$bad = try { (Invoke-WebRequest "$url/v1/report" -Method Post -ContentType 'application/json' -Body '{}' -UseBasicParsing).StatusCode } catch { [int]$_.Exception.Response.StatusCode }
"  GET → $get（應為 405）；空的 JSON → $bad（應為 400）"
if ($get -ne 405 -or $bad -ne 400) { throw '伺服器回應不對，請把上面的輸出交給 Claude。' }
""
"部署好了：$url/v1/report"
"把這個網址交給 Claude，填進各程式的 ENDPOINT。"
