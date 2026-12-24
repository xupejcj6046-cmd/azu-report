// 看閃退回報：整理成「哪個程式、哪一版、哪個錯、出現幾次、在哪些顯示卡上」。
//   node scripts/summary.mjs --local          本機模擬的資料
//   node scripts/summary.mjs --remote [天數]   正式資料（要先用部署那個帳號登入 wrangler）
import { execFileSync } from "node:child_process";
import { writeFileSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, dirname } from "node:path";
import { fileURLToPath } from "node:url";

const args = process.argv.slice(2);
const where = args.includes("--remote") ? "--remote" : "--local";
const days = Number(args.find((a) => /^\d+$/.test(a)) ?? 30);
const since = new Date(Date.now() - days * 86400_000).toISOString().slice(0, 10);

const sql = `SELECT app, version, kind, code, location, SUM(n) AS times, MAX(day) AS last_day,
  GROUP_CONCAT(DISTINCT gpu) AS gpus, GROUP_CONCAT(DISTINCT os) AS oses
  FROM agg WHERE day >= '${since}'
  GROUP BY app, version, kind, code, location ORDER BY times DESC LIMIT 100`;

const here = dirname(fileURLToPath(import.meta.url));
const tmp = mkdtempSync(join(tmpdir(), "azu-report-"));
const file = join(tmp, "summary.sql");
writeFileSync(file, sql);
let out;
try {
  out = execFileSync(
    process.execPath,
    [join(here, "..", "node_modules", "wrangler", "bin", "wrangler.js"), "d1", "execute", "azu-report", where, "--json", "--file", file],
    { encoding: "utf8", cwd: join(here, ".."), stdio: ["ignore", "pipe", "pipe"], maxBuffer: 64 * 1024 * 1024 },
  );
} finally {
  rmSync(tmp, { recursive: true, force: true });
}
const rows = JSON.parse(out)[0].results;
const kind = { panic: "閃退", abnormal_exit: "非正常結束", error: "出錯" };
console.log(`閃退回報（${since} 起，${days} 天，${where === "--remote" ? "正式" : "本機"}）`);
if (rows.length === 0) {
  console.log("沒有回報。");
} else {
  console.log("程式 | 版本 | 種類 | 錯誤代碼 | 位置 | 次數 | 最近 | 顯示卡");
  for (const r of rows) {
    console.log(
      [r.app, r.version, kind[r.kind] ?? r.kind, r.code, r.location || "（沒有）", r.times, r.last_day, r.gpus].join(" | "),
    );
  }
}
