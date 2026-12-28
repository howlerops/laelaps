// The packaged app in Chrome against a stub hub that is slow on purpose: what a person sees while it connects.
import http from "node:http"; import fs from "node:fs"; import path from "node:path"; import { execFileSync } from "node:child_process";
import puppeteer from "puppeteer-core"; import { WebSocketServer } from "ws";
const PORT = 8131, HUB = `http://localhost:${PORT}`, SITE = process.env.SITE, TAG = process.env.TAG;
const log = (...a) => console.log(TAG, ...a), sleep = (ms) => new Promise((r) => setTimeout(r, ms));
let runState = "running", online = true, hang = false, up = true;
const iso = (s = 0) => new Date(Date.now() + s * 1000).toISOString();
const ws1 = () => ({ workspace_id: "ws_1", name: "fix-the-footer", status: "active", instance: "standard-2", egress: [], run_state: runState, image_tag: "v1", created_at: "2026-12-20T00:00:00Z", repos: [{ repo: "acme/site", dir: "site", work_branch: "sm/fix-the-footer" }], machine_id: "mch_ws_1", launch_thread_id: "th_new", owner_user_id: "u", login_from: "ws_home" });
const home = { ...ws1(), workspace_id: "ws_home", name: "home", run_state: "running", repos: [], machine_id: "mch_ws_home", launch_thread_id: null, login_from: null };
const me = { id: "u", name: "Ada" }, idea = { id: "id_1", title: "A place for talks", body: "Talk first, then build it.", version: 1, version_id: "v1", by: me, created_at_ms: Date.now() - 9e6, updated_at_ms: Date.now() - 7e5 };
const say = (seq, task, at, event) => ({ seq, task_id: task, run_id: `r_${task}`, ts: iso(at), event });
const ASK = "Fix the footer. It overlaps the form on phones.";
const events = { th_new: () => [say(1, "tk_1", -4, { type: "UserMessage", message_id: "m1", parts: [{ type: "text", text: ASK }] })],
  th_old: () => [say(1, "tk_1", -900, { type: "UserMessage", message_id: "m1", parts: [{ type: "text", text: ASK }] }), say(2, "tk_1", -890, { type: "RunStarted" }), say(3, "tk_1", -600, { type: "RunFinished", outcome: { type: "success" } }), say(4, "tk_2", -5, { type: "UserMessage", message_id: "m2", parts: [{ type: "text", text: "Now make the button green." }] })],
  th_ask: () => [say(1, "tk_1", -3, { type: "UserMessage", message_id: "m1", parts: [{ type: "text", text: "What should I build first?" }] })] };
const threads = [["th_new", "Fix the footer"], ["th_old", "Fix the footer, again"]].map(([id, title]) => ({ thread_id: id, title, machine_id: "mch_ws_1", status: "running", agent: "teumi", updated_at: iso(-5) }));
const read = (req) => new Promise((ok) => { const c = []; req.on("data", (d) => c.push(d)).on("end", () => ok(Buffer.concat(c).toString())); });
const server = http.createServer(async (req, res) => {
  const url = new URL(req.url, HUB), p = url.pathname, on = `${req.method} ${p}`;
  const json = (body, status = 200) => { res.writeHead(status, { "content-type": "application/json" }); res.end(JSON.stringify(body)); };
  if (p.startsWith("/v1") || p === "/healthz") {
    if (!up && p === "/v1/threads") return json({ error: "unavailable", message: "down" }, 503);
    await read(req);
    if (/subscribe-ticket$|terminal-ticket$/.test(p)) return json({ ticket: "x" });
    if (on === "POST /v1/auth/email/redeem") return; // never answers
    const th = /^GET \/v1\/threads\/(\w+)$/.exec(on); if (th) return json({ thread_id: th[1], title: threads.find((t) => t.thread_id === th[1])?.title });
    const got = { "GET /healthz": { name: "hub", ok: true }, "GET /v1/machines": { machines: [{ machine_id: "mch_ws_1", name: "sandbox ws_1", presence: { state: online ? "online" : "offline" } }, { machine_id: "mch_ws_home", name: "sandbox ws_home", presence: { state: "online" } }] }, "GET /v1/threads": { threads }, "GET /v1/workspaces": { workspaces: [home, ws1()] }, "GET /v1/workspaces/ws_1": ws1(), "GET /v1/workspaces/ws_home": home, "GET /v1/workspaces/ws_home/signins": { claude: true, chatgpt: false, checked_at: 1 }, "GET /v1/workspaces/ws_1/signins": { claude: true, chatgpt: false, checked_at: 1 }, "GET /v1/github/repos": { accounts: [], installations: [], repos: [], install_url: null, master_key: true, truncated: false }, "GET /v1/auth/options": { email: true, github: false }, "GET /v1/ideas": { ideas: url.search.includes("deleted") ? [] : [idea], next: null }, "GET /v1/ideas/id_1": idea, "GET /v1/ideas/id_1/detours": { of: null, detours: [] }, "GET /v1/ideas/id_1/talks": { talks: [] }, "GET /v1/ideas/id_1/thoughts": { thoughts: [] }, "GET /v1/ideas/id_1/sketches": { sketches: [] }, "GET /v1/ideas/id_1/files": { files: [], deleted: [], reader: false, arriving: [] }, "GET /v1/ideas/id_1/ask": { thread_id: "th_ask", computer: { id: "mch_ws_1", name: "your cloud computer", presence: "online", cloud: true }, computers: [], cloud: "mch_ws_1" } }[on];
    return got ? json(got) : json({ error: "not_found", message: "no" }, 404);
  }
  let f = path.join(SITE, p === "/" ? "index.html" : p); if (!fs.existsSync(f) || fs.statSync(f).isDirectory()) f = path.join(SITE, "index.html");
  const kind = { ".js": "text/javascript", ".css": "text/css", ".html": "text/html", ".wasm": "application/wasm", ".json": "application/json", ".svg": "image/svg+xml", ".png": "image/png", ".woff2": "font/woff2" }[path.extname(f)] ?? "application/octet-stream";
  res.writeHead(200, { "content-type": kind }); res.end(fs.readFileSync(f));
}).listen(PORT);
new WebSocketServer({ server }).on("connection", (s, req) => {
  if (req.url.includes("/terminal")) return s.close; // opens, says nothing
  const id = /threads\/(\w+)\//.exec(req.url)?.[1]; if (hang) return;
  for (const envelope of events[id]?.() ?? []) s.send(JSON.stringify({ type: "event", envelope }));
  s.send(JSON.stringify({ type: "live" }));
});
const browser = await puppeteer.launch({ executablePath: process.env.CHROME, headless: true, args: ["--no-sandbox"] });
const SESSION = JSON.stringify({ token: "t", user: { id: "u", display_name: "Ada" }, org: { id: "o", name: "Lab" }, role: "owner" });
const visit = async (box, hash = "", calm = false, signed = true) => {
  const page = await (await browser.createBrowserContext()).newPage(); await page.setViewport({ ...box, deviceScaleFactor: 2 });
  await page.emulateMediaFeatures([{ name: "prefers-color-scheme", value: "dark" }, { name: "prefers-reduced-motion", value: calm ? "reduce" : "no-preference" }]);
  page.on("pageerror", (e) => log("PAGE ERROR", String(e).slice(0, 300)));
  await page.evaluateOnNewDocument((SESSION, HUB, signed) => { if (location.origin !== HUB || !signed) return; localStorage.setItem("probe", "1"); const starts = String.prototype.startsWith; String.prototype.startsWith = function (x, n) { if (String(this) === "probe") { String.prototype.startsWith = starts; for (const [k, v] of [["sm.session", SESSION], ["sm.hub", HUB], ["laelaps.setup", "skipped"]]) localStorage.setItem(x + k, v); return false; } return starts.call(this, x, n); }; }, SESSION, HUB, signed);
  await page.goto(`${HUB}/${hash}`); await sleep(3500); return page;
};
const all = (page) => page.evaluate(() => { const out = []; const walk = (r) => { for (const e of r.querySelectorAll("*")) { if (e.shadowRoot) walk(e.shadowRoot); if (e.children.length === 0 && e.textContent.trim() && !/SCRIPT|STYLE|NOSCRIPT/.test(e.tagName)) out.push(e.textContent.trim()); } }; walk(document); return out; });
const place = (page, label) => page.evaluate((label) => { const walk = (r) => { for (const e of r.querySelectorAll("*")) { if (e.shadowRoot) { const h = walk(e.shadowRoot); if (h) return h; } if (e.getAttribute("aria-label") === label || (e.children.length === 0 && e.textContent.trim() === label)) { const b = e.getBoundingClientRect(); if (b.width && b.height) return { x: b.x + b.width / 2, y: b.y + b.height / 2 }; } } return null; }; return walk(document); }, label);
const press = async (page, label) => { for (let i = 0; i < 40; i++, await sleep(250)) { const at = await place(page, label); if (at) return page.mouse.click(at.x, at.y); } throw new Error(`no ${label}: ${JSON.stringify((await all(page)).slice(0, 40))}`); };
// What the browser runs, and whether it stops when nothing is on its way.
const moving = (page) => page.evaluate(() => { let n = 0; const names = {}; const walk = (r) => { for (const e of r.querySelectorAll("*")) { if (e.shadowRoot) walk(e.shadowRoot); const a = getComputedStyle(e).animationName; if (a && a !== "none") { n++; names[a] = (names[a] ?? 0) + 1; } } }; walk(document); return names; });
const shot = (p, name) => p.screenshot({ path: `out/${TAG}-${name}.png` });
const film = async (p, name, ms = 3600) => { if (TAG === 'before') return; // stands still: Chrome sends no frames
  const file = `out/${TAG}-${name}.webm`; const r = await p.screencast({ path: file, fps: 30 }); await sleep(ms); await r.stop(); };
const boxes = { desktop: { width: 1280, height: 800 }, phone: { width: 390, height: 844, isMobile: true, hasTouch: true } };
const scene = async (name, run) => { try { await run(); } catch (e) { log("STOPPED at", name, String(e).slice(0, 700)); process.exitCode = 1; } };
for (const [size, box] of Object.entries(boxes)) {
  await scene(`connecting ${size}`, async () => { hang = true; runState = "running"; const p = await visit(box, "#/t/th_old"); log("connecting", size, await moving(p)); await shot(p, `connecting-${size}`); await film(p, `connecting-${size}`); hang = false; await p.close(); hang = false; });
  await scene(`ready ${size}`, async () => { runState = "starting"; online = false; const p = await visit(box, "#/t/th_new"); log("getting ready", size, await moving(p)); await shot(p, `ready-${size}`); await film(p, `ready-${size}`); runState = "running"; online = true; await p.close(); });
  await scene(`waking ${size}`, async () => { runState = "stopped"; const p = await visit(box, "#/t/th_old"); log("waking", size, await moving(p)); await shot(p, `waking-${size}`); if (size === "phone") await film(p, `waking-${size}`); runState = "running"; await p.close(); });
  await scene(`ask ${size}`, async () => { const p = await visit(box); await press(p, "Ideas"); await press(p, "A place for talks"); await sleep(1200); if (size === "phone") { await press(p, "Ask Teumi about this idea"); await sleep(1200); } log("ask", size, await moving(p)); await shot(p, `ask-${size}`); await p.close(); });
  await scene(`down ${size}`, async () => { up = false; const p = await visit(box); await sleep(1500); log("down", size, await moving(p)); await shot(p, `down-${size}`); up = true; await p.close(); });
  await scene(`signing in ${size}`, async () => { const p = await visit(box, `signin#token=sml_${"a".repeat(64)}`, false, false); log("signin", size, await moving(p)); await shot(p, `signin-${size}`); await p.close(); });
}
await scene("calm", async () => { hang = true; const p = await visit(boxes.phone, "#/t/th_old", true); log("reduced motion", await moving(p)); await shot(p, "calm-phone"); await p.close(); hang = false; });
for (const f of fs.readdirSync("out").filter((f) => f.startsWith(TAG) && f.endsWith(".webm"))) { execFileSync("ffmpeg", ["-v", "error", "-y", "-i", `out/${f}`, "-vf", "fps=20,split[a][b];[a]palettegen=max_colors=64[p];[b][p]paletteuse=dither=none", `out/${f.replace(".webm", ".gif")}`]); execFileSync("ffmpeg", ["-v", "error", "-y", "-i", `out/${f}`, "-c:v", "libx264", "-pix_fmt", "yuv420p", "-vf", "pad=ceil(iw/2)*2:ceil(ih/2)*2", `out/${f.replace(".webm", ".mp4")}`]); fs.rmSync(`out/${f}`); }
await browser.close(); server.close(); setTimeout(() => process.exit(), 500);
