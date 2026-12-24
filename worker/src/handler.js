// 收報告、清舊資料的實作（入口在 index.js；入口檔只能有 default 匯出）。
import { validate, schema } from "./validate.js";

export const DAILY_CAP = 2000;
export const SAMPLES_PER_FINGERPRINT = 20;
export const KEEP_DAYS = 90;

const empty = (status) => new Response(null, { status });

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
    const ip = request.headers.get("cf-connecting-ip") || "unknown";
    const { success } = await env.RATE_LIMITER.limit({ key: ip });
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
  // 全站每天最多 2,000 份，超過的回 204、不寫入。檢查寫在 INSERT 裡面：
  // D1 一次只跑一個 batch，同時進來的請求不會都看到 1,999 而一起寫入。
  // 樣本先寫，兩句看到的是同一個總數。

  const r = report;
  const stored = JSON.stringify({
    app: r.app, version: r.version, kind: r.kind, code: r.code, location: r.location, frames: r.frames,
    os: r.os, cpu: r.cpu, gpu: r.gpu, ram: r.ram, fingerprint: r.fingerprint,
  });
  await env.DB.batch([
    env.DB.prepare(
      `INSERT INTO samples (day, fingerprint, report)
       SELECT ?1, ?2, ?3 WHERE (SELECT COUNT(*) FROM samples WHERE fingerprint = ?2) < ?4
         AND (SELECT COALESCE(SUM(n), 0) FROM agg WHERE day = ?1) < ?5`,
    ).bind(day, r.fingerprint, stored, SAMPLES_PER_FINGERPRINT, DAILY_CAP),
    env.DB.prepare(
      `INSERT INTO agg (day, fingerprint, kind, app, version, code, location, os, cpu, gpu, ram, n)
       SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, 1
       WHERE (SELECT COALESCE(SUM(n), 0) FROM agg WHERE day = ?1) < ?12
       ON CONFLICT (day, fingerprint, kind, os, cpu, gpu, ram) DO UPDATE SET n = n + 1`,
    ).bind(day, r.fingerprint, r.kind, r.app, r.version, r.code, r.location, r.os, r.cpu, r.gpu, r.ram, DAILY_CAP),
  ]);
  return empty(204);
}

export async function purge(env, now = Date.now()) {
  const cutoff = utcDay(now - KEEP_DAYS * 86400_000);
  await env.DB.batch([
    env.DB.prepare("DELETE FROM agg WHERE day < ?1").bind(cutoff),
    env.DB.prepare("DELETE FROM samples WHERE day < ?1").bind(cutoff),
  ]);
  return cutoff;
}

