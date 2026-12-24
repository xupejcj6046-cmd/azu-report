// 欄位驗證：跟 Rust 套件用同一份 schema/report-v1.json，規則逐條對應 schema.rs。
import S from "../../crates/azu-report/schema/report-v1.json";

const re = (s) => new RegExp(s, "u");
const P = Object.fromEntries(Object.entries(S.patterns).map(([k, v]) => [k, re(v)]));
const CPU = S.cpu_patterns.map(re);
const GPU = S.gpu_patterns.map(re);

export const schema = S;

function rootAllowed(app, root) {
  const a = S.apps[app];
  return (
    S.common_roots.includes(root) ||
    S.known_crates.includes(root) ||
    (a && (a.roots.includes(root) || a.main_root === root))
  );
}

const isStr = (v) => typeof v === "string";

// 模組或函式名稱裡連續 5 個以上數字（電話、帳號、編號）不收；行號不算。
// 跟 Rust 端 schema.rs 的 long_digit_run 同一條規則，Rust 端會先把這種值換成空的或 "?"。
const LONG_DIGITS = /[0-9]{5,}/;

export function validLocation(app, loc) {
  if (!isStr(loc)) return false;
  if (loc === "") return true;
  if (loc.length > 160) return false;
  if (LONG_DIGITS.test(loc.replace(/:[0-9]+$/, ""))) return false;
  const a = S.apps[app];
  if (a && a.mpv_modules && a.mpv_modules.length > 0) {
    return P.mpv_location.test(loc) && a.mpv_modules.includes(loc.slice(4)) && loc.startsWith("mpv/");
  }
  const m = P.rust_location.exec(loc);
  return !!m && rootAllowed(app, m[1]);
}

export function validFrame(app, f) {
  if (!isStr(f)) return false;
  if (f === "?") return true;
  if (f.length > 200) return false;
  if (LONG_DIGITS.test(f)) return false;
  const m = P.frame.exec(f);
  return !!m && rootAllowed(app, m[1]);
}

export async function fingerprint(app, version, code, location) {
  const data = new TextEncoder().encode(`${app}\n${version}\n${code}\n${location}`);
  const d = new Uint8Array(await crypto.subtle.digest("SHA-256", data));
  return [...d.slice(0, 8)].map((b) => b.toString(16).padStart(2, "0")).join("");
}

// 回傳 null 表示合格，否則回傳不合格的欄位名。
export async function validate(r) {
  if (!r || typeof r !== "object" || Array.isArray(r)) return "body";
  const keys = Object.keys(r);
  if (keys.length !== S.fields.length || !S.fields.every((k) => keys.includes(k))) return "fields";
  if (!isStr(r.app) || !Object.hasOwn(S.apps, r.app)) return "app";
  if (!isStr(r.version) || r.version.length > 40 || !P.version.test(r.version)) return "version";
  if (!S.kinds.includes(r.kind)) return "kind";
  if (!isStr(r.code) || !P.code.test(r.code)) return "code";
  if (!validLocation(r.app, r.location)) return "location";
  if (!Array.isArray(r.frames) || r.frames.length > S.max_frames || !r.frames.every((f) => validFrame(r.app, f)))
    return "frames";
  if (!isStr(r.os) || !(r.os === S.other || P.os.test(r.os))) return "os";
  if (!isStr(r.cpu) || !(r.cpu === S.other || (r.cpu.length <= 60 && CPU.some((x) => x.test(r.cpu))))) return "cpu";
  if (!isStr(r.gpu) || !(r.gpu === S.other || (r.gpu.length <= 60 && GPU.some((x) => x.test(r.gpu))))) return "gpu";
  if (!S.ram.includes(r.ram)) return "ram";
  if (!isStr(r.fingerprint) || !P.fingerprint.test(r.fingerprint)) return "fingerprint";
  if (r.fingerprint !== (await fingerprint(r.app, r.version, r.code, r.location))) return "fingerprint";
  return null;
}
