// Pictures of the packaged app against the stand-in hub (stub.mjs). CI only.
//   node shots.mjs <assets dir> <out dir>
import fs from "node:fs";
import http from "node:http";
import path from "node:path";
import { chromium } from "playwright-core";
import { answer, LOGS, TERMINAL_TEXT } from "./stub.mjs";

const [assets, out] = process.argv.slice(2);
fs.mkdirSync(out, { recursive: true });
const TYPES = { ".html": "text/html", ".js": "text/javascript", ".mjs": "text/javascript", ".wasm": "application/wasm", ".css": "text/css", ".json": "application/json", ".png": "image/png", ".svg": "image/svg+xml", ".woff2": "font/woff2", ".webmanifest": "application/manifest+json" };
const server = http.createServer((req, res) => {
  const p = decodeURIComponent(new URL(req.url, "http://x").pathname);
  let file = path.join(assets, p);
  if (!file.startsWith(path.resolve(assets)) && !file.startsWith(assets)) return res.writeHead(403).end();
  if (!fs.existsSync(file) || fs.statSync(file).isDirectory()) file = path.join(assets, "index.html");
  res.writeHead(200, { "content-type": TYPES[path.extname(file)] ?? "application/octet-stream" });
  fs.createReadStream(file).pipe(res);
});
await new Promise((r) => server.listen(4173, "127.0.0.1", r));
const BASE = "http://127.0.0.1:4173";
const browser = await chromium.launch({ channel: "chrome", args: ["--no-sandbox"] });
const SIZES = { phone: { width: 390, height: 844, dpr: 2 }, desk: { width: 1280, height: 800, dpr: 1.5 } };
const problems = [];

async function start(size, scheme, mode, { signedIn = true, height } = {}) {
  const s = SIZES[size];
  const context = await browser.newContext({ viewport: { width: s.width, height: height ?? s.height }, deviceScaleFactor: s.dpr, colorScheme: scheme, hasTouch: size === "phone", isMobile: size === "phone", serviceWorkers: "block" });
  // The app starts dark whatever the system says (settings.json), so light is chosen as Settings would.
  await context.addInitScript((a) => { window.__scheme = a; }, scheme);
  const page = await context.newPage();
  const state = { mode };
  page.on("pageerror", (e) => problems.push(`${size}/${scheme}/${mode}: ${e.message}`));
  await page.route(/127\.0\.0\.1:4173\/(v1|healthz)/, async (route) => {
    const r = route.request();
    const u = new URL(r.url());
    const a = answer(state.mode, r.method(), u.pathname + u.search, r.postData());
    if (a.abort) return route.abort();
    return route.fulfill({ status: a.status, contentType: "application/json", body: JSON.stringify(a.body) });
  });
  await page.routeWebSocket(/\/v1\/threads\/([^/]+)\/subscribe/, (ws) => {
    const id = /threads\/([^/]+)\//.exec(ws.url())[1];
    setTimeout(() => {
      if (state.mode === "cut") return ws.close();
      for (const envelope of LOGS[id] ?? []) ws.send(JSON.stringify({ type: "event", envelope }));
      ws.send(JSON.stringify({ type: "live" }));
    }, 50);
  });
  await page.routeWebSocket(/\/v1\/workspaces\/[^/]+\/terminal/, (ws) => { setTimeout(() => ws.send(Buffer.from(TERMINAL_TEXT)), 100); });
  if (signedIn) {
    const at = state.mode;
    if (at === "down") state.mode = "used";
    await page.goto(`${BASE}/signin#token=sml_${"a".repeat(64)}`);
    await page.waitForTimeout(2500);
    state.mode = at;
  } else await page.goto(`${BASE}/`);
  await page.waitForTimeout(1500);
  if (scheme === "light") await light(page, signedIn);
  return { page, state, context };
}
/** Light: the app's own stored choice, wherever nsh keeps it, then a reload. */
async function light(page) {
  await page.evaluate(() => {
    const keys = Object.keys(localStorage);
    const like = keys.find((k) => k.endsWith("sm.hub")) ?? keys.find((k) => k.endsWith("sm.session"));
    const key = like ? like.replace(/sm\.(hub|session)$/, "sm.appearance") : "sm.appearance";
    localStorage.setItem(key, "light");
  });
  await page.reload();
  await page.waitForTimeout(2500);
}
/** Any attribute equal to the test id (nsh's name for it is not ours to know). */
const at = (page, id) => page.locator(`xpath=//*[@*[.="${id}"]]`).first();
const press = async (page, id, wait = 700) => { await at(page, id).click({ timeout: 8000 }); await page.waitForTimeout(wait); };
const type = async (page, id, text) => { const el = at(page, id); await el.click({ timeout: 8000 }); await page.keyboard.type(text); await page.waitForTimeout(250); };

const SHOTS = [
  ["05-home", "used", {}, async () => {}],
  ["c1-context", "used", {}, async (p) => { await press(p, "context-open", 1500); }],
  ["c2-context-full", "used", { height: 1700 }, async (p) => { await press(p, "context-open", 1500); await press(p, "context-project-acme/orders-api"); await press(p, "entry-open-ctx_2"); await press(p, "context-older"); }],
  ["c3-add", "used", {}, async (p) => { await press(p, "context-open", 1500); await press(p, "context-add"); await press(p, "context-save"); }],
  ["c4-empty", "first", {}, async (p) => { await press(p, "setup-skip", 1000); await press(p, "context-open", 1500); }],
  ["c5-connect", "first", {}, async (p) => { await press(p, "setup-skip", 1000); await press(p, "context-open", 1500); await press(p, "context-connect"); }],
  ["c6-task", "used", { height: 1900 }, async (p) => { await press(p, "session-th_done", 1800); }],
  ["c7-task-note", "used", {}, async (p) => { await press(p, "session-th_done", 1800); await press(p, "task-note"); }],
  ["c8-keep", "used", { height: 1500 }, async (p) => { await press(p, "session-th_done", 1800); await press(p, "keep-a3"); }],
];
const only = process.env.ONLY ? new RegExp(process.env.ONLY) : null;
let dumped = false;
const jobs = [];
for (const [name, mode, options, steps] of SHOTS) {
  if (only && !only.test(name)) continue;
  for (const size of ["phone", "desk"]) {
    if (name === "29-palette" && size === "phone") continue;
    for (const scheme of size === "phone" || /^c[16]/.test(name) ? ["dark", "light"] : ["dark"]) jobs.push({ name, mode, options, steps, size, scheme });
  }
}
async function worker() {
  for (let job = jobs.shift(); job; job = jobs.shift()) {
    const { name, mode, options, steps, size, scheme } = job;
    const { page, state, context } = await start(size, scheme, mode, options);
    try {
      await steps(page, size, state);
    } catch (e) {
      problems.push(`${name} ${size} ${scheme}: ${String(e.message).split("\n")[0]}`);
    }
    if (!dumped) {
      dumped = true;
      fs.writeFileSync(path.join(out, "dom.html"), await page.content());
      fs.writeFileSync(path.join(out, "storage.json"), JSON.stringify(await page.evaluate(() => ({ ...localStorage }))));
    }
    await page.screenshot({ path: path.join(out, `${name}-${size}-${scheme}.png`) });
    await context.close();
  }
}
await Promise.all(Array.from({ length: 8 }, worker));
fs.writeFileSync(path.join(out, "problems.txt"), problems.join("\n"));
console.log(problems.join("\n") || "no problems");
await browser.close();
server.close();
