import { describe, it, expect, beforeEach } from "vitest";
import { env } from "cloudflare:workers";
import { createExecutionContext, createScheduledController, waitOnExecutionContext } from "cloudflare:test";
import worker from "../src/index.js";
import { handleReport, purge, utcDay, DAILY_CAP } from "../src/handler.js";
import { validate } from "../src/validate.js";
import fixtures from "../../crates/azu-report/schema/fixtures.json";

const good = fixtures.valid[0];
let ipSeq = 0;

function req(body, { ip, ct = "application/json", method = "POST", path = "/v1/report", raw = false } = {}) {
  return new Request(`https://azu-report.example.workers.dev${path}`, {
    method,
    headers: { "content-type": ct, "cf-connecting-ip": ip ?? `203.0.113.${++ipSeq % 250}` },
    body: method === "GET" ? undefined : raw ? body : JSON.stringify(body),
  });
}

// 不經過頻率限制的 env（測其他規則用）。
const noLimit = () => ({ DB: env.DB });

async function rows(sql, ...args) {
  return (await env.DB.prepare(sql).bind(...args).all()).results;
}

beforeEach(async () => {
  await env.DB.batch([env.DB.prepare("DELETE FROM agg"), env.DB.prepare("DELETE FROM samples")]);
});

describe("shared fixtures (same file as the Rust tests)", () => {
  it("accepts every valid report", async () => {
    for (const r of fixtures.valid) expect(await validate(r), JSON.stringify(r)).toBeNull();
  });
  it("refuses every invalid report", async () => {
    for (const [name, r] of Object.entries(fixtures.invalid)) expect(await validate(r), name).not.toBeNull();
  });
});

describe("POST /v1/report", () => {
  it("stores a valid report and answers 204", async () => {
    const res = await handleReport(req(good), noLimit());
    expect(res.status).toBe(204);
    const agg = await rows("SELECT * FROM agg");
    expect(agg).toHaveLength(1);
    expect(agg[0].n).toBe(1);
    expect(agg[0].location).toBe("krokiet/src/model.rs:214");
  });

  it("refuses broken JSON, wrong type, missing and extra fields", async () => {
    const e = noLimit();
    expect((await handleReport(req("{not json", { raw: true }), e)).status).toBe(400);
    expect((await handleReport(req(good, { ct: "text/plain" }), e)).status).toBe(415);
    const missing = { ...good };
    delete missing.gpu;
    expect((await handleReport(req(missing), e)).status).toBe(400);
    expect((await handleReport(req({ ...good, message: "C:\\Users\\王曦\\a.txt" }), e)).status).toBe(400);
    expect((await handleReport(req([good]), e)).status).toBe(400);
    expect((await handleReport(req(null), e)).status).toBe(400);
    expect(await rows("SELECT * FROM agg")).toHaveLength(0);
  });

  it("refuses values outside the whitelist", async () => {
    for (const [name, r] of Object.entries(fixtures.invalid)) {
      const res = await handleReport(req(r), noLimit());
      expect(res.status, name).toBe(400);
    }
    expect(await rows("SELECT * FROM agg")).toHaveLength(0);
  });

  it("refuses bodies over 2 KB, with or without Content-Length", async () => {
    const big = JSON.stringify({ ...good, pad: "x".repeat(2100) });
    expect((await handleReport(req(big, { raw: true }), noLimit())).status).toBe(413);
    const stream = new ReadableStream({
      start(c) {
        c.enqueue(new TextEncoder().encode(big));
        c.close();
      },
    });
    const r = new Request("https://x/v1/report", {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: stream,
      duplex: "half",
    });
    expect((await handleReport(r, noLimit())).status).toBe(413);
  });

  it("refuses invalid UTF-8", async () => {
    const bytes = new Uint8Array([0x7b, 0xff, 0xfe, 0x7d]);
    expect((await handleReport(req(bytes, { raw: true }), noLimit())).status).toBe(400);
  });

  it("only answers POST /v1/report", async () => {
    expect((await worker.fetch(req(good, { path: "/" }), noLimit())).status).toBe(404);
    expect((await worker.fetch(req(good, { path: "/v1/reports" }), noLimit())).status).toBe(404);
    expect((await worker.fetch(req(null, { method: "GET" }), noLimit())).status).toBe(405);
  });

  it("aggregates: same day + fingerprint + hardware is one row with a count", async () => {
    for (let i = 0; i < 3; i++) expect((await handleReport(req(good), noLimit())).status).toBe(204);
    const other = { ...good, gpu: "AMD Radeon RX 7900 XTX" };
    await handleReport(req(other), noLimit());
    const agg = await rows("SELECT gpu, n FROM agg ORDER BY gpu");
    expect(agg).toEqual([
      { gpu: "AMD Radeon RX 7900 XTX", n: 1 },
      { gpu: "NVIDIA GeForce RTX 4070", n: 3 },
    ]);
  });

  it("keeps panic and abnormal_exit apart", async () => {
    await handleReport(req(good), noLimit());
    await handleReport(req({ ...good, kind: "abnormal_exit" }), noLimit());
    expect(await rows("SELECT kind, n FROM agg ORDER BY kind")).toEqual([
      { kind: "abnormal_exit", n: 1 },
      { kind: "panic", n: 1 },
    ]);
  });

  it("keeps at most 20 samples per fingerprint", async () => {
    for (let i = 0; i < 25; i++) await handleReport(req(good), noLimit());
    expect((await rows("SELECT COUNT(*) AS c FROM samples"))[0].c).toBe(20);
    expect((await rows("SELECT n FROM agg"))[0].n).toBe(25);
  });

  it("stops writing after the daily cap but still answers 204", async () => {
    const day = utcDay(Date.now());
    await env.DB.prepare(
      "INSERT INTO agg (day, fingerprint, kind, app, version, code, location, os, cpu, gpu, ram, n) VALUES (?1,'ffffffffffffffff','panic','AzuMeowClean','1.0.0','E0000','','其他','其他','其他','8GB 級',?2)",
    )
      .bind(day, DAILY_CAP)
      .run();
    expect((await handleReport(req(good), noLimit())).status).toBe(204);
    expect(await rows("SELECT * FROM agg WHERE fingerprint = ?1", good.fingerprint)).toHaveLength(0);
    expect((await rows("SELECT COUNT(*) AS c FROM samples"))[0].c).toBe(0);
  });

  it("daily cap holds when many reports arrive together at 1,999", async () => {
    const day = utcDay(Date.now());
    await env.DB.prepare(
      "INSERT INTO agg (day, fingerprint, kind, app, version, code, location, os, cpu, gpu, ram, n) VALUES (?1,'ffffffffffffffff','panic','AzuMeowClean','1.0.0','E0000','','其他','其他','其他','8GB 級',?2)",
    )
      .bind(day, DAILY_CAP - 1)
      .run();
    const statuses = await Promise.all(Array.from({ length: 20 }, () => handleReport(req(good), noLimit())));
    expect(statuses.every((s) => s.status === 204)).toBe(true);
    expect((await rows("SELECT SUM(n) AS t FROM agg WHERE day = ?1", day))[0].t).toBe(DAILY_CAP);
    expect((await rows("SELECT COUNT(*) AS c FROM samples"))[0].c).toBe(1);
  });

  it("only exactly application/json is accepted", async () => {
    expect((await handleReport(req(good, { ct: "application/jsonp" }), noLimit())).status).toBe(415);
    expect((await handleReport(req(good, { ct: "application/json-foo" }), noLimit())).status).toBe(415);
    expect((await handleReport(req(good, { ct: "application/json; charset=utf-8" }), noLimit())).status).toBe(204);
  });

  it("rate limit: 11th report from one address within a minute gets 429", async () => {
    const statuses = [];
    for (let i = 0; i < 12; i++) statuses.push((await handleReport(req(good, { ip: "198.51.100.7" }), env)).status);
    expect(statuses.filter((s) => s === 204).length).toBe(10);
    expect(statuses.slice(10)).toEqual([429, 429]);
    // Another address is not affected.
    expect((await handleReport(req(good, { ip: "198.51.100.8" }), env)).status).toBe(204);
  });
});

describe("tables", () => {
  it("have no IP or identity column", async () => {
    for (const t of ["agg", "samples"]) {
      const cols = (await rows(`PRAGMA table_info(${t})`)).map((c) => c.name.toLowerCase());
      for (const bad of ["ip", "addr", "address", "user", "host", "machine", "device_id", "uuid", "country", "city"]) {
        expect(cols.some((c) => c.includes(bad)), `${t}.${bad}`).toBe(false);
      }
    }
  });

  it("stored sample holds only the fixed fields", async () => {
    await handleReport(req(good), noLimit());
    const s = JSON.parse((await rows("SELECT report FROM samples"))[0].report);
    expect(Object.keys(s).sort()).toEqual(Object.keys(good).sort());
  });
});

describe("90-day purge", () => {
  it("deletes rows older than 90 days, keeps newer ones", async () => {
    const now = Date.UTC(2026, 11, 24);
    const old = utcDay(now - 91 * 86400_000);
    const edge = utcDay(now - 90 * 86400_000);
    const ins = (d) =>
      env.DB.prepare(
        "INSERT INTO agg (day, fingerprint, kind, app, version, code, location, os, cpu, gpu, ram) VALUES (?1,'0000000000000000','panic','AzuMeowClean','1.0.0','E0000','','其他','其他','其他','8GB 級')",
      ).bind(d);
    await env.DB.batch([ins(old), ins(edge), ins(utcDay(now))]);
    await env.DB.prepare("INSERT INTO samples (day, fingerprint, report) VALUES (?1, 'x', '{}')").bind(old).run();
    expect(await purge(env, now)).toBe(edge);
    expect((await rows("SELECT day FROM agg ORDER BY day")).map((r) => r.day)).toEqual([edge, utcDay(now)]);
    expect(await rows("SELECT * FROM samples")).toHaveLength(0);
  });

  it("runs from the cron trigger", async () => {
    const ctx = createExecutionContext();
    await worker.scheduled(createScheduledController({ cron: "17 3 * * *" }), env, ctx);
    await waitOnExecutionContext(ctx);
  });
});
