// The packaged app in Chrome against a stub hub: a 200 MB file whose connection is cut, and the recorder.
import http from "node:http"; import fs from "node:fs"; import crypto from "node:crypto"; import path from "node:path"; import puppeteer from "puppeteer-core";
const PORT = 8130, HUB = `http://localhost:${PORT}`, DIST = "site", PART = 4 * 1024 * 1024;
const me = { id: "u", name: "Jacob" }, now = Date.now(), M = 60000;
const idea = { id: "id_1", title: "Talk it, then build it", body: "A place where an idea starts as a talk.", version: 1, version_id: "v1", by: me, created_at_ms: now - 90 * M, updated_at_ms: now - 12 * M };
const TALK = "Keith: So the thing I keep coming back to is, I talk for an hour and then it's gone. Gone how? I mean, it's in my head, but nobody can build it.\n\nWhat if it just kept everything, and I could walk back through it? Then we'd need it to pull out the pieces for us.";
const two = { ...idea, id: "idea_b", title: "What it costs", body: "Ten a month for a small group.\n\n## A discount\n\nTwo months free for a whole year.\n\n- Teachers pay half\n- Anyone can try it for a week\n", version: 2, version_id: "v2" };
const end = (i, state, thought) => ({ id: i.id, title: i.title, thought: thought ?? null, state, changed: state === "open" ? null : { by: { id: "k", name: "Keith" }, at_ms: now - 30 * M }, by: { id: "k", name: "Keith" }, created_at_ms: now - 50 * M, updated_at_ms: now - 20 * M });
const uploads = new Map(), files = []; let n = 0, cuts = [2, 9], puts = 0; const log = (...a) => console.log(...a);
const marks = []; { let at = 0; for (const s of TALK.split(/(?<=[.?!])\s+/)) { const from = Buffer.byteLength(TALK.slice(0, TALK.indexOf(s, at))); at = TALK.indexOf(s, at) + s.length; marks.push([from, from + Buffer.byteLength(s), marks.length * 4000, marks.length * 4000 + 3500]); } }
const thoughts = [];
const cloud = { id: "mch_ws_1", name: "your cloud computer", presence: "online", cloud: true }, mac = { id: "mch_1", name: "macbook", presence: "online" };
const home = { workspace_id: "ws_home", name: "home", status: "active", instance: "standard-2", egress: [], run_state: "running", image_tag: "v1", created_at: "2026-12-20T00:00:00Z", repos: [], machine_id: "mch_ws_home", launch_thread_id: null, owner_user_id: "u", login_from: null };
const ask = { state: { thread_id: null, computer: null, computers: [], cloud: null }, signed: false, answer: [500, {}] };
const row = (f) => ({ id: f.id, idea_id: "id_1", name: f.name, mime_type: f.mime, size: f.bytes.length, by: me, created_at_ms: f.at, url: `${HUB}/f/${f.id}?exp=1&sig=a`, reading: f.reading ?? null });
const about = (u) => ({ id: u.id, name: u.name, size: u.size, part_size: PART, at: u.got, heard_at_ms: u.heard, file: null });
const read = (req) => new Promise((ok, no) => { const c = []; req.on("data", (d) => c.push(d)).on("end", () => ok(Buffer.concat(c))).on("error", no); });
const server = http.createServer(async (req, res) => {
  const url = new URL(req.url, HUB), p = url.pathname, on = `${req.method} ${p}`;
  const json = (body, status = 200) => { res.writeHead(status, { "content-type": "application/json" }); res.end(JSON.stringify(body)); };
  const up = /^\/v1\/ideas\/id_1\/uploads(?:\/(\w+)(\/finish)?)?$/.exec(p);
  if (up) {
    if (req.method === "POST" && !up[1]) { const b = JSON.parse(await read(req)), key = req.headers["idempotency-key"]; let u = [...uploads.values()].find((x) => x.key === key); if (!u) { u = { id: `idf_${++n}`, key, name: b.name, mime: b.mime_type, size: b.size ?? null, got: 0, parts: [], heard: Date.now() }; uploads.set(u.id, u); } log("begin", u.name, u.got); return json(about(u), 201); }
    const u = uploads.get(up[1]); if (!u) return json({ error: "not_found", message: "start again" }, 404);
    if (req.method === "PUT") {
      const at = Number(url.searchParams.get("at")); puts++;
      if (u.size && cuts.includes(puts)) { log("cut the line at", at); let some = 0; req.on("data", (d) => { some += d.length; if (some > 500000) req.socket.destroy(); }); return; }
      const b = await read(req); if (at === u.got) { u.parts.push(b); u.got += b.length; u.heard = Date.now(); } if (!u.size) log("sound", at, b.length); return json(about(u));
    }
    if (req.method === "DELETE") { uploads.delete(u.id); return json({ id: u.id, deleted: true }); }
    const last = await read(req); const bytes = Buffer.concat(u.parts); const head = last.length ? JSON.parse(last).head : null; if (head) Buffer.from(head, "base64").copy(bytes);
    log("finish", u.name, bytes.length, head ? "with a head" : "", crypto.createHash("sha256").update(bytes).digest("hex").slice(0, 16)); uploads.delete(u.id); files.unshift({ id: u.id, name: u.name, mime: u.mime, bytes, at: Date.now() }); fs.writeFileSync(`out/${u.id}`, bytes.subarray(0, 50e6)); return json(row(files[0]));
  }
  if (p.startsWith("/f/")) { const f = files.find((x) => x.id === p.slice(3)); const r = /bytes=(\d+)-(\d*)/.exec(req.headers.range ?? ""); const from = r ? +r[1] : 0, to = r && r[2] ? +r[2] : f.bytes.length - 1; log("plays", f.name, req.headers.range); res.writeHead(r ? 206 : 200, { "content-type": f.mime, "accept-ranges": "bytes", ...(r && { "content-range": `bytes ${from}-${to}/${f.bytes.length}` }) }); return res.end(f.bytes.subarray(from, to + 1)); }
  if (p.startsWith("/v1") || p === "/healthz") {
    const got = { "GET /healthz": { name: "hub", ok: true }, "GET /v1/machines": { machines: [] }, "GET /v1/threads": { threads: [] }, "GET /v1/workspaces": { workspaces: ask.signed ? [home] : [] }, "GET /v1/workspaces/ws_home/signins": { claude: true, chatgpt: false, checked_at: 1 }, "GET /v1/github/repos": { accounts: [], installations: [], repos: [], install_url: null, master_key: true, truncated: false }, "GET /v1/auth/options": { email: true, github: false }, "GET /v1/ideas": { ideas: url.search.includes("deleted") ? [] : [idea], next: null }, "GET /v1/ideas/id_1": idea, "GET /v1/ideas/id_1/detours": { of: null, detours: [end(two, "open"), end({ id: "idea_c", title: "A version for schools" }, "back"), end({ id: "idea_d", title: "Only by voice" }, "dropped")] }, "GET /v1/ideas/idea_b": two, "GET /v1/ideas/idea_b/detours": { of: end(idea, "open", "It should cost less than a coffee a week, or nobody will bother."), detours: [] }, ...Object.fromEntries(["talks", "thoughts", "sketches"].map((k) => [`GET /v1/ideas/idea_b/${k}`, { [k]: [] }])), "GET /v1/ideas/idea_b/files": { files: [], deleted: [], reader: false, arriving: [] }, "GET /v1/ideas/idea_b/ask": { thread_id: null, computer: { id: "m", name: "macbook", presence: "online" }, computers: [] }, "GET /v1/ideas/id_1/talks": { talks: globalThis.talks ?? [] }, "GET /v1/ideas/id_1/thoughts": { thoughts }, "GET /v1/ideas/id_1/sketches": { sketches: [] }, "GET /v1/ideas/id_1/versions": { versions: [], next: null }, "GET /v1/ideas/id_1/ask": ask.state, "GET /v1/ideas/id_1/files": { files: files.map(row), deleted: [], reader: false, arriving: [...uploads.values()].map(about) } }[on];
    if (on === "GET /v1/ideas/id_1/talks/it_1") return json({ ...globalThis.talks[0], body: TALK, sentences: marks });
    if (on === "POST /v1/ideas/id_1/thoughts") { const b = JSON.parse(await read(req)); const [s, e] = [marks[b.from - 1], marks[b.to - 1]]; const t = { id: `ih_${thoughts.length}`, talk_id: "it_1", talk_title: "Voice", words: Buffer.from(TALK).subarray(s[0], e[1]).toString(), start: s[0], end: e[1], said: [s[2], e[3]], by: me, created_at_ms: Date.now() }; thoughts.push(t); log("thought", t.words); return json(t, 201); }
    if (on === "POST /v1/ideas/id_1/ask") { log("asked", (await read(req)).toString()); return json(ask.answer[1], ask.answer[0]); }
    return got ? json(got) : json({ error: "not_found", message: "no" }, 404);
  }
  const f = path.join(DIST, p === "/" ? "index.html" : p); if (!fs.existsSync(f) || fs.statSync(f).isDirectory()) { res.writeHead(200, { "content-type": "text/html" }); return res.end(fs.readFileSync(path.join(DIST, "index.html"))); }
  const kind = { ".js": "text/javascript", ".css": "text/css", ".html": "text/html", ".wasm": "application/wasm", ".json": "application/json" }[path.extname(f)] ?? "application/octet-stream";
  res.writeHead(200, { "content-type": kind }); res.end(fs.readFileSync(f));
}).listen(PORT);
fs.mkdirSync("out", { recursive: true });
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const browser = await puppeteer.launch({ executablePath: process.env.CHROME, headless: true, protocolTimeout: 240000, args: ["--no-sandbox", "--use-fake-ui-for-media-stream", "--use-fake-device-for-media-stream", "--autoplay-policy=no-user-gesture-required"] });
const SESSION = JSON.stringify({ token: "t", user: { id: "u", display_name: "Jacob" }, org: { id: "o", name: "Lab" }, role: "owner" });
const visit = async (box) => {
  const page = await browser.newPage(); await page.setViewport({ ...box, deviceScaleFactor: 2 });
  page.on("pageerror", (e) => log("PAGE ERROR", String(e).slice(0, 300))); page.on("console", (m) => m.type() === "error" && log("console:", m.text().slice(0, 200)));
  await page.evaluateOnNewDocument((SESSION, HUB) => { if (location.origin !== HUB) return; localStorage.setItem("probe", "1"); const starts = String.prototype.startsWith; String.prototype.startsWith = function (x, n) { if (String(this) === "probe") { String.prototype.startsWith = starts; for (const [k, v] of [["sm.session", SESSION], ["sm.hub", HUB], ["laelaps.setup", "skipped"]]) localStorage.setItem(x + k, v); return false; } return starts.call(this, x, n); }; const A = window.Audio, all = (window.__audio = []); const play = HTMLMediaElement.prototype.play; HTMLMediaElement.prototype.play = function () { if (!all.includes(this)) all.push(this); return play.call(this); }; }, SESSION, HUB);
  await page.goto(HUB); await sleep(4000); return page;
};
const texts = (page) => page.evaluate(() => { const out = []; const walk = (r) => { for (const e of r.querySelectorAll("*")) { if (e.shadowRoot) walk(e.shadowRoot); if (e.children.length === 0 && e.textContent.trim() && !/SCRIPT|STYLE|NOSCRIPT/.test(e.tagName)) out.push(e.textContent.trim()); } }; walk(document); return out; });
const place = (page, label) => page.evaluate((label) => { const hits = []; const walk = (r) => { for (const e of r.querySelectorAll("*")) { if (e.shadowRoot) walk(e.shadowRoot); const own = e.getAttribute("aria-label") === label || (e.children.length === 0 && (e.textContent.trim() === label || (e.textContent.trim().length > 10 && label.startsWith(e.textContent.trim())))); if (own) { const b = e.getBoundingClientRect(); if (b.width && b.height) hits.push({ x: b.x + b.width / 2, y: b.y + b.height / 2, tag: e.tagName, e }); } } }; walk(document); const h = hits[0]; if (!h) return null; h.e.scrollIntoView({ block: "center" }); const b = h.e.getBoundingClientRect(); return { x: b.x + b.width / 2, y: b.y + b.height / 2, tag: h.tag }; }, label);
const press = async (page, label, ms = 15000) => { for (const end = Date.now() + ms; Date.now() < end; await sleep(250)) { const at = await place(page, label); if (at) { await sleep(150); const now = (await place(page, label)) ?? at; await page.mouse.click(now.x, now.y); return true; } } log("NO", label, JSON.stringify((await texts(page)).slice(0, 60))); throw new Error(`no ${label}`); };
const until = async (what, test, ms = 60000) => { for (const end = Date.now() + ms; Date.now() < end; await sleep(200)) if (await test()) return true; log("TIMED OUT", what); return false; };
const says = (page, words, ms) => until(words, async () => (await texts(page)).some((t) => t.includes(words)), ms);
let step = "open";
try {
  for (const [name, box] of [["desktop", { width: 1280, height: 860 }], ["phone", { width: 390, height: 844, isMobile: true, hasTouch: true }]]) {
    globalThis.talks = [{ id: "it_1", title: "Voice", chars: 240, by: me, created_at_ms: now - 80 * M }];
    if (thoughts.length === 0) thoughts.push({ id: "ih_1", talk_id: "it_1", talk_title: "Voice", words: "It should cost less than a coffee a week, or nobody will bother.", start: 0, end: 10, said: null, by: me, created_at_ms: now });
    const shot = (p, what) => p.screenshot({ path: `out/d-${what}-${name}.png` });
    step = `page ${name}`; const p = await visit(box); await press(p, "Ideas"); await press(p, "Talk it, then build it"); await says(p, "Detours"); await press(p, "Finished (2)"); await sleep(500); await shot(p, "1-page");
    step = `start ${name}`; await press(p, "Go off on something"); await sleep(600); await shot(p, "2-start"); await press(p, "Cancel");
    step = `detour ${name}`; await press(p, "What it costs"); await says(p, "A detour of"); await sleep(600); await shot(p, "3-detour");
    if (name === "desktop") { step = "palette"; await p.keyboard.press("KeyB"); await says(p, "Pick what goes"); await sleep(500); await shot(p, "4-back-by-key"); await p.goBack().catch(() => {}); }
    else { await press(p, "Bring back…"); await says(p, "Pick what goes"); }
    step = `back ${name}`; await press(p, "Teachers pay half").catch(() => {}); await sleep(400); await shot(p, "5-back");
    if (name === "desktop") { step = "search"; await p.close(); const q = await visit(box); await press(q, "Ideas"); await press(q, "Talk it, then build it"); await says(q, "Detours"); await sleep(500); await q.keyboard.down("Control"); await q.keyboard.press("KeyK"); await q.keyboard.up("Control"); await sleep(800); await shot(q, "6-search"); await q.keyboard.type("detour"); await sleep(600); await shot(q, "7-search-detour"); await q.close(); }
  }
} catch (e) { log("STOPPED at", step, String(e)); const pages = await browser.pages(); await pages.at(-1)?.screenshot({ path: "out/stopped.png" }).catch(() => {}); process.exitCode = 1; }
await browser.close(); server.close(); fs.rmSync("film.mov", { force: true }); setTimeout(() => process.exit(), 500);
