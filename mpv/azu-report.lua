-- 阿梓喵影：錯誤回報（阿梓系列共用 azu-report）
--
-- 這支腳本只寫檔案：
--   1. mpv 的警告和錯誤寫進 ~~/azu/logs/ 的輪替紀錄（單檔 1 MB、留 4 份，不收這支腳本自己的訊息）
--   2. 錯誤寫成「待處理」記錄，下次開啟時由 azu-report.exe 問要不要傳
-- 記號檔、預覽視窗、排隊、上傳都交給 ~~/azu/azu-report.exe，呼叫時只用固定參數
-- （指令、程序編號、版本號），不把任何訊息文字拼進指令。
--
-- 錯誤代碼：
--   E2001 檔案開不起來（end-file 的 error）
--   E2002 解碼錯誤（ffmpeg、vd、ad）
--   E2003 影像或聲音輸出錯誤（vo、ao、d3d11、vulkan、libplacebo、hwdec）
--   E2004 其他模組的錯誤
--
-- 已知限制：Lua 載入前就出的錯抓不到；mpv 整個當掉時只知道「非正常結束」。

local utils = require 'mp.utils'
local msg = require 'mp.msg'

local SCRIPT = mp.get_script_name()   -- 通常是 azu-report
local AZU_BUILD = 1                   -- 阿梓喵影自己的版號：mpv 版本-azu<這個數字>
local LOG_MAX = 1024 * 1024
local LOG_KEEP = 4
local ERRORS_PER_RUN = 3

local o = {
    -- 測試用：改用別的工具或資料夾（正式使用不用設）
    tool = '~~/azu/azu-report.exe',
    log_dir = '~~/azu/logs',
}
require('mp.options').read_options(o, 'azu-report')

local function expand(p) return mp.command_native({ 'expand-path', p }) end
local tool = expand(o.tool)
local log_dir = expand(o.log_dir)
-- 跟 azu-report.exe 用同一個位置（同意設定、待處理記錄都不跟著 mpv 資料夾走）
local state_dir = utils.join_path(utils.join_path(os.getenv('LOCALAPPDATA') or '', 'AzuMeowPlay'), 'azu-report')
local pending_dir = utils.join_path(state_dir, 'pending')
local pid = mp.get_property_number('pid', 0)

-- 版本：mpv 0.41.0 → 0.41.0-azu1；格式不對就不寫待處理記錄（工具也會再檢查一次）
local function version()
    local v = mp.get_property('mpv-version', '')
    local a, b, c = v:match('(%d+)%.(%d+)%.(%d+)')
    if not a then return nil end
    return string.format('%d.%d.%d-azu%d', tonumber(a), tonumber(b), tonumber(c), AZU_BUILD)
end
local VERSION = version()

local function file_exists(p)
    local i = utils.file_info(p)
    return i ~= nil and i.is_file
end

-- 建資料夾交給小工具：參數直接交給程式，不經過 cmd.exe，路徑裡有 & ^ ( 也不會被拆開
local function mkdir(p)
    if utils.file_info(p) then return true end
    if not file_exists(tool) then return false end
    local r = mp.command_native({ name = 'subprocess', playback_only = false, args = { tool, 'mkdir', p } })
    return r ~= nil and r.status == 0
end

-- ---------- 輪替紀錄 ----------

local log_file, log_written, log_part = nil, 0, 0
local stamp = os.date('%Y%m%d-%H%M%S')

local function prune_logs(keep)
    local names = utils.readdir(log_dir, 'files') or {}
    local mine = {}
    for _, n in ipairs(names) do
        if n:match('^azumeowplay%-.*%.log$') then mine[#mine + 1] = n end
    end
    table.sort(mine)  -- 檔名開頭是時間，照名字排就是照時間排
    while #mine > keep do
        os.remove(utils.join_path(log_dir, table.remove(mine, 1)))
    end
end

local function open_log()
    if log_file then log_file:close() end
    if not mkdir(log_dir) then return false end
    prune_logs(LOG_KEEP - 1)
    local name = string.format('azumeowplay-%s-%d%s.log', stamp, pid, log_part == 0 and '' or ('-' .. log_part))
    log_file = io.open(utils.join_path(log_dir, name), 'ab')
    log_written, log_part = 0, log_part + 1
    return log_file ~= nil
end

local function write_log(level, prefix, text)
    local line = string.format('%s [%s] %s: %s\r\n', os.date('%Y-%m-%d %H:%M:%S'), level, prefix, (text:gsub('[\r\n]+$', '')))
    if not log_file or log_written + #line > LOG_MAX then
        if not open_log() then return end
    end
    log_file:write(line)
    log_file:flush()
    log_written = log_written + #line
end

-- ---------- 待處理記錄 ----------

local seen, recorded = {}, 0

local function code_for(prefix)
    local top = prefix:match('^[^/]+') or prefix
    if top == 'ffmpeg' or top == 'vd' or top == 'ad' then return 'E2002' end
    if top == 'vo' or top == 'ao' or top == 'd3d11' or top == 'vulkan' or top == 'libplacebo' or top == 'hwdec' then
        return 'E2003'
    end
    return 'E2004'
end

local function write_pending(code, location)
    if not VERSION or recorded >= ERRORS_PER_RUN then return end
    local key = code .. '|' .. location
    if seen[key] then return end
    seen[key] = true
    recorded = recorded + 1
    if not mkdir(pending_dir) then return end
    -- 位置只放模組名稱（例如 ffmpeg/video），不放訊息內容
    local body = table.concat({ 'azu-report-pending 1', 'kind=error', 'code=' .. code,
        'version=' .. VERSION, 'location=' .. location, '---', '' }, '\n')
    -- 先寫暫存檔，寫完再改名，小工具不會讀到寫一半的檔案
    local name = string.format('%d-%d-%d-%s-error', os.time(), pid, recorded, code)
    local tmp = utils.join_path(pending_dir, name .. '.tmp' .. pid)
    local f = io.open(tmp, 'wb')
    if f then
        f:write(body)
        f:close()
        if not os.rename(tmp, utils.join_path(pending_dir, name .. '.pending')) then os.remove(tmp) end
    end
end

mp.enable_messages('warn')
mp.register_event('log-message', function(e)
    -- 自己的訊息不收，避免寫紀錄又產生訊息的無限迴圈
    if e.prefix == SCRIPT then return end
    write_log(e.level, e.prefix, e.text)
    if e.level == 'error' or e.level == 'fatal' then
        write_pending(code_for(e.prefix), e.prefix)
    end
end)

mp.register_event('end-file', function(e)
    if e.reason == 'error' then write_pending('E2001', 'cplayer') end
end)

-- ---------- 記號檔與下次開啟的詢問（交給工具） ----------

-- 回傳 true 表示小工具跑完而且成功（不等它的呼叫一律回傳 nil）
local function run_tool(args, detach)
    if not file_exists(tool) then return false end
    local cmd = { name = 'subprocess', playback_only = false, detach = detach, args = { tool } }
    for _, a in ipairs(args) do cmd.args[#cmd.args + 1] = a end
    if detach then
        mp.command_native_async(cmd, function() end)
        return nil
    end
    local r = mp.command_native(cmd)
    return r ~= nil and r.status == 0
end

if VERSION and pid > 0 then
    -- 建記號檔＋處理上次的問題（會跳預覽視窗，所以不等它）
    run_tool({ 'start', tostring(pid), VERSION }, true)
    mp.register_event('shutdown', function()
        if log_file then log_file:close() end
        run_tool({ 'stop', tostring(pid) }, false)
    end)
end

-- ---------- 阿梓設定 > 錯誤回報 ----------

local function set_mode(m, text)
    return function()
        if run_tool({ 'mode', m }, false) then
            mp.osd_message('錯誤回報：' .. text, 3)
        else
            mp.osd_message('錯誤回報：設定沒有存成功，請確認 azu-report.exe 在 portable_config\\azu 裡', 5)
        end
    end
end
mp.add_key_binding(nil, 'mode-ask', set_mode('ask', '每次問我'))
mp.add_key_binding(nil, 'mode-auto', set_mode('auto', '自動傳送'))
mp.add_key_binding(nil, 'mode-never', set_mode('never', '不要傳送（還沒送出的報告已清掉）'))
mp.add_key_binding(nil, 'open-logs', function() run_tool({ 'open-logs' }, true) end)
mp.add_key_binding(nil, 'issue', function()
    if VERSION then run_tool({ 'issue', VERSION }, true) end
end)
mp.add_key_binding(nil, 'show-mode', function()
    run_tool({ 'get-mode' }, false)
    local f = io.open(utils.join_path(state_dir, 'mode.txt'), 'rb')
    local m = f and f:read('*a') or 'ask'
    if f then f:close() end
    local names = { ask = '每次問我', auto = '自動傳送', never = '不要傳送' }
    mp.osd_message('錯誤回報目前是：' .. (names[m] or '每次問我') ..
        '\n只傳程式版本、錯誤發生在程式的哪一行、Windows 版本和硬體型號，不傳檔名、路徑或任何你輸入的內容；伺服器不存 IP。', 6)
end)
