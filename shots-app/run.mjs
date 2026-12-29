// The packaged app in Chrome against a stub hub: starting an idea and a code task from an empty start.
import http from "node:http"; import fs from "node:fs"; import path from "node:path"; import puppeteer from "puppeteer-core"; import { WebSocketServer } from "ws";
const PORT = 8130, HUB = `http://localhost:${PORT}`, DIST = "site", log = (...a) => console.log(...a);
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const me = { id: "u", name: "Jacob" };
const WORDS = "an app where the three of us plan trips together and split what it costs";
const CODE = "Add a page that lists this week's builds";
const PAGE = "Plan a trip with a few friends in one place, and split what it costs.\n\n## What it does\n\n- Everyone adds places they want to go, and the group picks\n- Each cost says who paid and who it was for\n- At the end it shows who owes whom\n\n## Guesses\n\n- It is for the three of you first, not for anyone who signs up\n- Nobody pays inside the app\n";
const home = { workspace_id: "ws_home", name: "home", status: "active", instance: "standard-2", egress: [], run_state: "running", image_tag: "v1", created_at: "2026-12-20T00:00:00Z", repos: [], machine_id: "mch_ws_home", launch_thread_id: null, owner_user_id: "u", login_from: null };
const cloud = { id: "mch_ws_1", name: "your cloud computer", presence: "online", cloud: true };
const threads = new Map();
const tell = (id, event, extra = {}) => { const t = threads.get(id); const envelope = { seq: ++t.seq, ts: new Date().toISOString(), run_id: "r1", task_id: "tk_1", event, ...extra }; t.events.push(envelope); for (const s of t.sockets) s.send(JSON.stringify({ type: "event", envelope })); };
const talk = async (id, words) => { for (const w of words.split(/(?<= )/)) { tell(id, { type: "TextMessageContent", message_id: "m1", delta: w }); await sleep(12); } };
const thread = (id) => threads.set(id, { seq: 0, events: [], sockets: new Set() });
let S; const reset = () => { threads.clear(); S = { ideas: [], idea: null, ask: 0, task: null }; };
const teumi = async () => {
  thread("th_1"); tell("th_1", { type: "UserMessage", message_id: "u1", parts: [{ type: "text", text: WORDS }] });
  await sleep(3500); tell("th_1", { type: "RunStarted" }); await sleep(300);
  tell("th_1", { type: "ToolCallStart", tool_call_id: "t1", title: "fleet idea_read", kind: "other", status: "in_progress" }); await sleep(500); tell("th_1", { type: "ToolCallEnd", tool_call_id: "t1", status: "completed" });
  tell("th_1", { type: "ToolCallStart", tool_call_id: "t2", title: "fleet idea_save_page", kind: "other", status: "in_progress" }); await sleep(900);
  S.idea = { ...S.idea, title: "Trips for three", body: PAGE, version: 2, version_id: "v2", by: { ...me, agent: "teumi" }, updated_at_ms: Date.now() }; tell("th_1", { type: "ToolCallEnd", tool_call_id: "t2", status: "completed" });
  tell("th_1", { type: "TextMessageStart", message_id: "m1", role: "assistant" });
  await talk("th_1", "It's on the page, with two guesses you can throw out.\n\nWhen someone pays for the group, how should it be split?\n\n1. Evenly, every time\n2. Evenly unless you change it\n3. Each person picks what they were part of"); tell("th_1", { type: "TextMessageEnd", message_id: "m1" }); tell("th_1", { type: "RunFinished" });
};
const interview = async (words) => {
  thread("th_1"); tell("th_1", { type: "UserMessage", message_id: "u1", parts: [{ type: "text", text: words }] });
  await sleep(2500); tell("th_1", { type: "RunStarted" }); await sleep(300);
  tell("th_1", { type: "ToolCallStart", tool_call_id: "t1", title: "fleet idea_read", kind: "other", status: "in_progress" }); await sleep(500); tell("th_1", { type: "ToolCallEnd", tool_call_id: "t1", status: "completed" });
  tell("th_1", { type: "TextMessageStart", message_id: "m1", role: "assistant" });
  await talk("th_1", "Who should be able to build with it first?\n\n1. Just the three of us\n2. Anyone with an idea, no code needed\n3. Engineers who want a faster start"); tell("th_1", { type: "TextMessageEnd", message_id: "m1" }); tell("th_1", { type: "RunFinished" });
};
const again = async (words) => { const on = { task_id: "tk_2", run_id: "r2" }; tell("th_1", { type: "UserMessage", message_id: "u2", parts: [{ type: "text", text: words }] }, on); await sleep(500); tell("th_1", { type: "RunStarted" }, on); await sleep(600); S.idea = { ...S.idea, version: 3, version_id: "v3", body: PAGE.replace("- At the end", "- A cost is split evenly unless you change it\n- At the end"), updated_at_ms: Date.now() }; tell("th_1", { type: "TextMessageStart", message_id: "m2", role: "assistant" }, on); tell("th_1", { type: "TextMessageContent", message_id: "m2", delta: "That's on the page now.\n\nWho may add a cost?\n\n1. Any of us\n2. Only who paid" }, on); tell("th_1", { type: "TextMessageEnd", message_id: "m2" }, on); tell("th_1", { type: "RunFinished" }, on); };
const coder = async () => {
  thread("th_2"); S.task = { thread_id: "th_2", title: "Page of this week's builds", machine_id: "mch_ws_2", agent: "teumi", status: "running", updated_at: new Date().toISOString(), workspace: "ws_2" };
  tell("th_2", { type: "UserMessage", message_id: "u1", parts: [{ type: "text", text: CODE }] }); await sleep(2500); tell("th_2", { type: "RunStarted" });
  tell("th_2", { type: "ToolCallStart", tool_call_id: "t1", title: "Read app/routes.ts", kind: "read", status: "in_progress", locations: [{ path: "app/routes.ts" }] }); await sleep(600); tell("th_2", { type: "ToolCallEnd", tool_call_id: "t1", status: "completed" });
  tell("th_2", { type: "TextMessageStart", message_id: "m1", role: "assistant" }); await talk("th_2", "The builds are already in the database, so I'm adding the page at /builds and a link to it in the menu."); tell("th_2", { type: "TextMessageEnd", message_id: "m1" });
};
const read = (req) => new Promise((ok) => { const c = []; req.on("data", (d) => c.push(d)).on("end", () => ok(Buffer.concat(c).toString())); });
const server = http.createServer(async (req, res) => {
  const url = new URL(req.url, HUB), p = url.pathname, on = `${req.method} ${p}`;
  const json = (body, status = 200) => { res.writeHead(status, { "content-type": "application/json" }); res.end(JSON.stringify(body)); };
  if (p.startsWith("/v1") || p === "/healthz") {
    const body = req.method === "POST" ? JSON.parse((await read(req)) || "{}") : null; if (req.method === "POST") log(on, JSON.stringify(body).slice(0, 300));
    if (on === "POST /v1/ideas") { S.idea = { id: "id_1", title: body.title, body: body.body, version: 1, version_id: "v1", by: me, created_at_ms: Date.now(), updated_at_ms: Date.now() }; return json(S.idea, 201); }
    if (on === "POST /v1/ideas/id_1/ask") { if (S.gone) { await sleep(1800); if (S.gone.full) { S.gone.full = 0; return json({ error: "cloud_full", message: "no room" }, 429); } if (!S.gone.pressed && !body.restart) { S.gone.pressed = 1; } S.at = { thread_id: "th_3", computer: cloud, computers: [], cloud: cloud.id }; thread("th_3"); tell("th_3", { type: "UserMessage", message_id: "u9", parts: [{ type: "text", text: body.text }] }); void (async () => { await sleep(1500); tell("th_3", { type: "RunStarted" }); tell("th_3", { type: "TextMessageStart", message_id: "m9", role: "assistant" }); tell("th_3", { type: "TextMessageContent", message_id: "m9", delta: "Here it is, on the page." }); tell("th_3", { type: "TextMessageEnd", message_id: "m9" }); tell("th_3", { type: "RunFinished" }); })(); return json({ thread_id: "th_3", task_id: "tk_1", computer: cloud }, 202); } S.ask++; await sleep(1500); if (S.ask === 1) return json({ error: "cloud_starting", message: "wait" }, 409); if (S.at) { void again(body.text); return json({ thread_id: "th_1", task_id: "tk_2", computer: cloud }, 202); } S.at = { thread_id: "th_1", computer: cloud, computers: [], cloud: cloud.id }; void (S.old ? interview(body.text) : teumi()); return json({ thread_id: "th_1", task_id: "tk_1", computer: cloud }, 202); }
    if (on === "POST /v1/workspaces") { await sleep(4000); const w = { ...home, workspace_id: "ws_2", name: "builds", machine_id: "mch_ws_2", repos: [{ repo: "howlerops/laelaps", dir: "laelaps", work_branch: "sm/builds" }], launch_thread_id: "th_2", login_from: "ws_home" }; S.made = w; void coder(); return json({ workspace: w, thread_id: "th_2", launch_thread_id: "th_2" }, 201); }
    if (/^POST \/v1\/threads\/th_1\/cancel$/.test(on)) { tell("th_1", { type: "RunError", reason: "cancelled", message: "cancelled before the runner started the task" }); return json({ task_id: "tk_1", status: "cancelled" }, 202); }
    if (/^POST \/v1\/threads\/\w+\/subscribe-ticket$/.test(on)) return json({ ticket: "k" }, 201);
    const got = { "GET /healthz": { name: "hub", ok: true }, "GET /v1/machines": { machines: S.made ? [{ machine_id: "mch_ws_2", name: "builds", kind: "sandbox", presence: "online", status: "active" }] : [] }, "GET /v1/threads": { threads: S.tasks ?? (S.task ? [S.task] : []) }, "GET /v1/threads/th_2": S.task, "GET /v1/threads/th_2/links": { links: [] }, "GET /v1/workspaces": { workspaces: [home, ...(S.made ? [S.made] : [])] }, "GET /v1/workspaces/ws_2": S.made, "GET /v1/workspaces/ws_home": home, "GET /v1/workspaces/ws_home/signins": { claude: true, chatgpt: false, checked_at: 1 }, "GET /v1/github/repos": { accounts: [{ login: "howlerops" }], installations: [{ id: 1, account: "howlerops" }], repos: ["howlerops/laelaps", "howlerops/teumi", "howlerops/nisse"].map((full_name) => ({ full_name, repo: full_name, default_branch: "main", private: true })), install_url: null, master_key: true, truncated: false }, "GET /v1/auth/options": { email: true, github: false }, "GET /v1/ideas": { ideas: S.list && !url.search.includes("deleted") ? S.list : S.idea && !url.search.includes("deleted") ? [S.idea] : [], next: null }, "GET /v1/ideas/id_1": S.idea, "GET /v1/ideas/id_1/detours": { of: null, detours: [] }, "GET /v1/ideas/id_1/versions": { versions: [], next: null }, "GET /v1/ideas/id_1/ask": S.at ?? { thread_id: null, computer: null, computers: [], cloud: null }, "GET /v1/ideas/id_1/files": { files: [], deleted: [], reader: false, arriving: [] }, ...Object.fromEntries(["talks", "thoughts", "sketches"].map((k) => [`GET /v1/ideas/id_1/${k}`, { [k]: [] }])) }[on];
    return got ? json(got) : (log("404", on), json({ error: "not_found", message: "no" }, 404));
  }
  const f = path.join(DIST, p === "/" ? "index.html" : p); const file = fs.existsSync(f) && !fs.statSync(f).isDirectory() ? f : path.join(DIST, "index.html");
  const kind = { ".js": "text/javascript", ".css": "text/css", ".html": "text/html", ".wasm": "application/wasm", ".json": "application/json", ".svg": "image/svg+xml", ".png": "image/png", ".woff2": "font/woff2", ".webmanifest": "application/manifest+json" }[path.extname(file)] ?? "application/octet-stream";
  res.writeHead(200, { "content-type": kind }); res.end(fs.readFileSync(file));
}).listen(PORT);
new WebSocketServer({ server }).on("connection", (s, req) => { const id = /threads\/(\w+)\//.exec(req.url)?.[1], t = threads.get(id); if (!t) return s.close(); s.send(JSON.stringify({ type: "snapshot", states: {}, at_seq: 0 })); for (const envelope of t.events) s.send(JSON.stringify({ type: "event", envelope })); s.send(JSON.stringify({ type: "live" })); t.sockets.add(s); s.on("close", () => t.sockets.delete(s)); });
fs.mkdirSync("out", { recursive: true });
const browser = await puppeteer.launch({ executablePath: process.env.CHROME, headless: true, protocolTimeout: 240000, args: ["--no-sandbox"] });
const SESSION = JSON.stringify({ token: "t", user: { id: "u", display_name: "Jacob" }, org: { id: "o", name: "Lab" }, role: "owner" });
const visit = async (box, kept = []) => {
  const ctx = await browser.createBrowserContext(); const page = await ctx.newPage(); await page.setViewport({ ...box, deviceScaleFactor: 2 });
  page.on("pageerror", (e) => log("PAGE ERROR", String(e).slice(0, 300))); page.on("console", (m) => m.type() === "error" && log("console:", m.text().slice(0, 200)));
  await page.evaluateOnNewDocument((SESSION, HUB, KEPT) => { if (location.origin !== HUB) return; localStorage.setItem("probe", "1"); const starts = String.prototype.startsWith; String.prototype.startsWith = function (x, n) { if (String(this) === "probe") { String.prototype.startsWith = starts; for (const [k, v] of [["sm.session", SESSION], ["sm.hub", HUB], ["laelaps.setup", "skipped"], ...KEPT]) localStorage.setItem(x + k, v); return false; } return starts.call(this, x, n); }; }, SESSION, HUB, kept);
  await page.goto(HUB); await sleep(4000); return page;
};
const texts = (page) => page.evaluate(() => { const out = []; const walk = (r) => { for (const e of r.querySelectorAll("*")) { if (e.shadowRoot) walk(e.shadowRoot); if (e.children.length === 0 && e.textContent.trim() && !/SCRIPT|STYLE|NOSCRIPT/.test(e.tagName)) out.push(e.textContent.trim()); } }; walk(document); return out; });
const place = (page, label) => page.evaluate((label) => { const hits = []; const walk = (r) => { for (const e of r.querySelectorAll("*")) { if (e.shadowRoot) walk(e.shadowRoot); const own = e.getAttribute("aria-label") === label || e.getAttribute("placeholder") === label || (e.children.length === 0 && e.textContent.trim() === label); if (own) { const b = e.getBoundingClientRect(); if (b.width && b.height) hits.push(e); } } }; walk(document); const e = hits[0]; if (!e) return null; e.scrollIntoView({ block: "center" }); const b = e.getBoundingClientRect(); return { x: b.x + b.width / 2, y: b.y + b.height / 2 }; }, label);
const press = async (page, label, ms = 15000) => { for (const end = Date.now() + ms; Date.now() < end; await sleep(250)) if (await place(page, label)) { await sleep(150); const now = await place(page, label); if (now) { await page.mouse.click(now.x, now.y); return; } } log("NO", label, JSON.stringify((await texts(page)).slice(0, 80))); throw new Error(`no ${label}`); };
const says = async (page, words, ms = 30000) => { for (const end = Date.now() + ms; Date.now() < end; await sleep(100)) if ((await texts(page)).join(" ").includes(words)) return; log("NEVER SAID", words, JSON.stringify((await texts(page)).slice(0, 80))); throw new Error(`never said ${words}`); };
let step = "open", last;
const FOCUSED = [["laelaps.view", "focused"]];
if (!process.env.ONLY_GONE)
for (const [name, box] of [["desktop", { width: 1280, height: 860 }], ["phone", { width: 390, height: 844, isMobile: true, hasTouch: true }]]) {
  const shot = (p, what) => p.screenshot({ path: `out/f-${what}-${name}.png` });
  const at = (m) => Date.now() - m * 60000; const iso = (m) => new Date(at(m)).toISOString();
  const row = (n, title, m) => ({ id: `id_${n}`, title, version: 2, version_id: `v${n}`, by: { ...me, agent: n % 2 ? "teumi" : undefined }, created_at_ms: at(m), updated_at_ms: at(m) });
  const full = () => { reset(); S.list = [row(1, "Test idea", 4), row(2, "Trips for three", 90), row(3, "A shared shopping list", 3000)];
    S.idea = { ...S.list[0], body: PAGE };
    S.tasks = [{ thread_id: "th_w", title: "Pricing page", machine_id: "mch_ws_2", agent: "teumi", status: "waiting", updated_at: iso(3), workspace: "ws_2", pending_interrupts: [{ interrupt_id: "i1", kind: "permission", title: "Run pnpm test", options: [{ option_id: "allow", name: "Allow" }, { option_id: "reject", name: "Deny" }] }] }, { thread_id: "th_r", title: "Fix the footer", machine_id: "mch_ws_2", agent: "teumi", status: "running", updated_at: iso(1), workspace: "ws_2" }, { thread_id: "th_d", title: "Add an agents file", machine_id: "mch_ws_2", agent: "teumi", status: "done", updated_at: iso(4000), workspace: "ws_2" }]; };
  try {
    step = `focused ${name}`; full(); const p = (last = await visit(box, FOCUSED)); await shot(p, "1-home"); await press(p, "More"); await sleep(600); await shot(p, "2-more"); await press(p, "Less"); await press(p, "Have code written"); await sleep(700); await shot(p, "3-code"); await press(p, "Open the full form"); await sleep(900); await shot(p, "4-form");
    step = `settings ${name}`; full(); const s = (last = await visit(box, FOCUSED)); await press(s, name === "phone" ? "Account: Jacob" : "Settings"); if (name === "phone") await press(s, "Settings"); await sleep(700); await shot(s, "5-settings"); await press(s, "Full"); await sleep(500); await press(s, name === "phone" ? "Back" : "Close").catch(() => {}); await sleep(800); await shot(s, "6-full");
    step = `new ${name}`; reset(); S.list = []; S.tasks = []; const n = (last = await visit(box)); await shot(n, "7-new"); await press(n, "Ideas first"); await sleep(900); await shot(n, "8-picked");
  } catch (e) { log("STOPPED at", step, String(e)); log(JSON.stringify((await texts(last)).slice(0, 80))); await last?.screenshot({ path: `out/stopped-focused-${name}.png` }).catch(() => {}); process.exitCode = 1; }
}
for (const [name, box] of process.env.ONLY_GONE ? [["desktop", { width: 1280, height: 860 }], ["phone", { width: 390, height: 844, isMobile: true, hasTouch: true }]] : []) {
  const shot = (p, what) => p.screenshot({ path: `out/g-${what}-${name}.png` });
  const setup = (min) => { reset(); S.gone = {}; S.idea = { id: "id_1", title: "Sorting, step by step", body: PAGE, version: 2, version_id: "v2", by: me, created_at_ms: Date.now(), updated_at_ms: Date.now() }; const ago = new Date(Date.now() - min * 60000).toISOString(); S.tasks = [{ thread_id: "th_1", title: "an app that shows how sorting works", machine_id: "mch_ws_1", agent: "teumi", status: "running", updated_at: ago, workspace: null, idea: { id: "id_1", title: "Sorting, step by step", now: true } }]; S.at = { thread_id: "th_1", computer: { ...cloud, away_since: ago }, computers: [], cloud: cloud.id }; thread("th_1"); tell("th_1", { type: "UserMessage", message_id: "u1", parts: [{ type: "text", text: "Show me" }] }, { ts: ago }); };
  try {
    step = `gone ${name}`; setup(4); const p = (last = await visit(box)); await shot(p, "0-home"); await press(p, "Sorting, step by step"); if (name === "phone") await press(p, "Ask Teumi").catch(() => {});
    await says(p, "isn't answering"); await sleep(600); await shot(p, "1-gone"); S.gone.full = name === "phone" ? 1 : 0; await press(p, "Start it and ask again"); await sleep(700); await shot(p, "2-pressed"); if (name === "phone") { await says(p, "have your question yet"); await sleep(300); await shot(p, "2b-undone"); await press(p, "Ask it again"); } await says(p, "Here it is, on the page."); await sleep(700); await shot(p, "3-back");
    step = `stop ${name}`; setup(0); const q = (last = await visit(box)); await press(q, "Ideas"); await press(q, "Sorting, step by step"); if (name === "phone") await press(q, "Go on with Teumi").catch(() => {}); await press(q, "Stop"); await says(q, "Stopped."); await sleep(600); await shot(q, "4-stopped");
  } catch (e) { log("STOPPED at", step, String(e)); log(JSON.stringify((await texts(last)).slice(0, 80))); await last?.screenshot({ path: `out/stopped-gone-${name}.png` }).catch(() => {}); process.exitCode = 1; }
}
if (!process.env.ONLY_FOCUSED && !process.env.ONLY_GONE)
for (const [name, box] of [["desktop", { width: 1280, height: 860 }], ["phone", { width: 390, height: 844, isMobile: true, hasTouch: true }]]) {
  const shot = (p, what) => p.screenshot({ path: `out/s-${what}-${name}.png` });
  try {
    // An idea from before: a line or two on its page, and nothing else (Jacob's own, 28 December).
    reset(); step = `old idea ${name}`; S.ask = 1; S.old = true; S.idea = { id: "id_1", title: "Test idea", body: "The idea is a simple to use applicatio ntaht builds new applications at the s peed of thought. Sample webpages turn into full fledged apps", version: 1, version_id: "v1", by: me, created_at_ms: Date.now(), updated_at_ms: Date.now() };
    const o = (last = await visit(box)); await press(o, "Ideas"); await press(o, "Test idea"); await says(o, "Interview me"); await sleep(1200); await shot(o, "o1-old");
    await press(o, "Add to this idea"); await sleep(700); await shot(o, "o2-add"); await press(o, "Start a side thought"); await sleep(700); await shot(o, "o3-aside"); await press(o, "Cancel"); await sleep(400);
    await press(o, "Interview me"); await sleep(900); await shot(o, "o4-asked"); await says(o, "Who should be able to build"); await sleep(2500); await shot(o, "o5-question");
    if (name === "phone") { await press(o, "The page"); await sleep(900); await shot(o, "o6-page"); }
  } catch (e) { log("STOPPED at", step, String(e)); await last?.screenshot({ path: `out/stopped-old-${name}.png` }).catch(() => {}); process.exitCode = 1; }
  try {
    reset(); step = `idea ${name}`; const p = (last = await visit(box)); await shot(p, "0-home"); await press(p, "Ideas"); await says(p, "Start"); await sleep(600); await shot(p, "1-empty");
    await press(p, "What's the idea? Say it any way you like."); await p.keyboard.type(WORDS); await sleep(300); await shot(p, "2-typed");
    await press(p, "Start"); await says(p, "Starting your cloud computer"); await sleep(700); await shot(p, "3-going"); await says(p, "Waking Teumi"); await sleep(400); await shot(p, "4-waking");
    await says(p, "how should it be split"); await sleep(2500); await shot(p, "5-answered"); await press(p, "Evenly unless you change it"); await sleep(3500); await shot(p, "5b-picked"); if (name === "desktop") { await p.mouse.move(700, 600); await p.mouse.wheel({ deltaY: 900 }); await sleep(700); await shot(p, "5c-parts"); } if (name === "phone") { await press(p, "The page"); await sleep(900); await shot(p, "6-page"); await p.mouse.move(200, 500); await p.mouse.wheel({ deltaY: 700 }); await sleep(700); await shot(p, "6b-parts"); }
  } catch (e) { log("STOPPED at", step, String(e)); await last?.screenshot({ path: `out/stopped-idea-${name}.png` }).catch(() => {}); process.exitCode = 1; }
  try {
    reset(); step = `code ${name}`; const q = (last = await visit(box)); await press(q, name === "phone" ? "What should we work on?" : "Fix a bug, add a page, answer a question"); await q.keyboard.type(CODE); await sleep(300); await shot(q, "7-code-typed"); await press(q, "Start");
    await says(q, "Which repo is this about?"); await sleep(500); await shot(q, "8-code-asks"); await press(q, "howlerops/laelaps"); await says(q, "Making its copy"); await sleep(1200); await shot(q, "9-code-going"); await says(q, "a link to it in the menu"); await sleep(800); await shot(q, "10-code-works");
  } catch (e) { log("STOPPED at", step, String(e)); log(JSON.stringify((await texts(last)).slice(0, 80))); await last?.screenshot({ path: `out/stopped-code-${name}.png` }).catch(() => {}); process.exitCode = 1; }
}
await browser.close(); server.close(); setTimeout(() => process.exit(), 500);
