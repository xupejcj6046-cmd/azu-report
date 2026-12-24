// azu-report：收阿梓系列的錯誤回報。
// 只有 POST /v1/report；只收固定格式欄位；不存 IP；彙總存次數；每天清 90 天以前的資料。
import { handleReport, purge } from "./handler.js";

const empty = (status) => new Response(null, { status });

export default {
  async fetch(request, env) {
    const url = new URL(request.url);
    if (url.pathname !== "/v1/report") return empty(404);
    if (request.method !== "POST") return new Response(null, { status: 405, headers: { allow: "POST" } });
    try {
      return await handleReport(request, env);
    } catch {
      return empty(500);
    }
  },
  async scheduled(_controller, env, ctx) {
    ctx.waitUntil(purge(env));
  },
};
