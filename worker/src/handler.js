// 收報告、清舊資料的實作（入口在 index.js；入口檔只能有 default 匯出）。
import { validate, schema } from "./validate.js";

export const DAILY_CAP = 2000;
// 額度按時間放出：UTC 第 h 點（0～23）結束前，當天最多收 ceil((h+1)/24 × DAILY_CAP) 份。
// 有人一早灌滿也只吃到目前為止的份，之後每小時還會再放出新的。
export function paceCap(ms) {
  const h = new Date(ms).getUTCHours();
  return Math.min(DAILY_CAP, Math.ceil(((h + 1) * DAILY_CAP) / 24));
}
export const SAMPLES_PER_FINGERPRINT = 20;
export const KEEP_DAYS = 90;

const empty = (status) => new Response(null, { status });

// 這個執行個體已知「這一小時額度用完」的時段（UTC 日期＋小時），用完就不再找 D1。
let fullSlot = null;
/// 測試用：清掉上面的記憶。
export function resetQuotaCache() {
  fullSlot = null;
}

/// 頻率限制的鍵：IPv4 用整個位址；IPv6 一般一戶就有一整段 /64，用前 64 位元，
/// 不然換個位址就能繞過。IP 只交給 Cloudflare 的計數器，不寫進資料庫。
export function rateKey(ip) {
  if (!ip || !ip.includes(":")) return ip || "unknown";
  // ::ffff:203.0.113.9 這種「IPv4 包在 IPv6 裡」的寫法照 IPv4 算，不然大家共用一個鍵
  if (ip.includes(".")) return ip.slice(ip.lastIndexOf(":") + 1);
  const [head, tail = ""] = ip.toLowerCase().split("::");
  const h = head ? head.split(":") : [];
  const t = ip.includes("::") ? (tail ? tail.split(":") : []) : [];
  const groups = ip.includes("::") ? [...h, ...Array(Math.max(0, 8 - h.length - t.length)).fill("0"), ...t] : h;
  return groups.slice(0, 4).map((g) => g.replace(/^0+(?=.)/, "")).join(":") + "::/64";
}

export function utcDay(ms) {
  return new Date(ms).toISOString().slice(0, 10);
}

async function readCapped(request, limit) {
  const len = request.headers.get("content-length");
  if (len !== null && (!/^\d+$/.test(len) || Number(len) > limit)) return null;
  if (!request.body) return "";
  const reader = request.body.getReader();
  const chunks = [];
  let total = 0;
  for (;;) {
    const { done, value } = await reader.read();
    if (done) break;
    total += value.byteLength;
    if (total > limit) {
      await reader.cancel();
      return null;
    }
    chunks.push(value);
  }
  const all = new Uint8Array(total);
  let off = 0;
  for (const c of chunks) {
    all.set(c, off);
    off += c.byteLength;
  }
  try {
    return new TextDecoder("utf-8", { fatal: true }).decode(all);
  } catch {
    return undefined;
  }
}

export async function handleReport(request, env, now = Date.now()) {
  // 只收 application/json（可帶 ; charset=...），application/jsonp 之類不算。
  const ct = (request.headers.get("content-type") || "").split(";")[0].trim().toLowerCase();
  if (ct !== "application/json") return empty(415);

  // 第一道防線：每個連線位置每分鐘最多 10 份。IP 只交給 Cloudflare 的計數器，不寫進資料庫。
  if (env.RATE_LIMITER) {
    const key = rateKey(request.headers.get("cf-connecting-ip"));
    const { success } = await env.RATE_LIMITER.limit({ key });
    if (!success) return empty(429);
  }

  const text = await readCapped(request, schema.max_body_bytes);
  if (text === null) return empty(413);
  if (text === undefined) return empty(400);
  let report;
  try {
    report = JSON.parse(text);
  } catch {
    return empty(400);
  }
  if ((await validate(report)) !== null) return empty(400);

  const day = utcDay(now);
  const slot = `${day}T${new Date(now).getUTCHours()}`;
  // 全站每天最多 2,000 份（按時間放出，見 paceCap），超過的回 204、不寫入。
  if (fullSlot === slot) return empty(204);
  // 先在 quota 拿一個名額（一列一天，不用加總 agg）；後面兩句用 changes() 確認
  // 上一句真的有寫入。D1 一個 batch 是同一個交易、依序執行，同時進來的請求
  // 不會一起超過上限。

  const r = report;
  const stored = JSON.stringify({
    app: r.app, version: r.version, kind: r.kind, code: r.code, location: r.location, frames: r.frames,
    os: r.os, cpu: r.cpu, gpu: r.gpu, ram: r.ram, fingerprint: r.fingerprint,
  });
  const res = await env.DB.batch([
    env.DB.prepare(
      `INSERT INTO quota (day, n) SELECT ?1, 1 WHERE ?2 > 0
       ON CONFLICT (day) DO UPDATE SET n = n + 1 WHERE n < ?2`,
    ).bind(day, paceCap(now)),
    env.DB.prepare(
      `INSERT INTO agg (day, fingerprint, kind, app, version, code, location, os, cpu, gpu, ram, n)
       SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, 1 WHERE changes() = 1
       ON CONFLICT (day, fingerprint, kind, os, cpu, gpu, ram) DO UPDATE SET n = n + 1`,
    ).bind(day, r.fingerprint, r.kind, r.app, r.version, r.code, r.location, r.os, r.cpu, r.gpu, r.ram),
    env.DB.prepare(
      `INSERT INTO samples (day, fingerprint, report)
       SELECT ?1, ?2, ?3 WHERE changes() = 1 AND (SELECT COUNT(*) FROM samples WHERE fingerprint = ?2) < ?4`,
    ).bind(day, r.fingerprint, stored, SAMPLES_PER_FINGERPRINT),
  ]);
  if (res[0].meta.changes === 0) fullSlot = slot;
  return empty(204);
}

export async function purge(env, now = Date.now()) {
  const cutoff = utcDay(now - KEEP_DAYS * 86400_000);
  await env.DB.batch([
    env.DB.prepare("DELETE FROM agg WHERE day < ?1").bind(cutoff),
    env.DB.prepare("DELETE FROM samples WHERE day < ?1").bind(cutoff),
    env.DB.prepare("DELETE FROM quota WHERE day < ?1").bind(cutoff),
  ]);
  return cutoff;
}

