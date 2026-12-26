// The packaged app in Chrome against a stub hub: a 200 MB file whose connection is cut, and the recorder.
import http from "node:http"; import fs from "node:fs"; import crypto from "node:crypto"; import path from "node:path"; import puppeteer from "puppeteer-core";
const PORT = 8130, HUB = `http://localhost:${PORT}`, DIST = "site", PART = 4 * 1024 * 1024;
const me = { id: "u", name: "Jacob" }, now = Date.now(), M = 60000;
const idea = { id: "id_1", title: "Talk it, then build it", body: "A place where an idea starts as a talk.", version: 1, version_id: "v1", by: me, created_at_ms: now - 90 * M, updated_at_ms: now - 12 * M };
const TALK = "Keith: So the thing I keep coming back to is, I talk for an hour and then it's gone. Gone how? I mean, it's in my head, but nobody can build it.\n\nWhat if it just kept everything, and I could walk back through it? Then we'd need it to pull out the pieces for us.";
const uploads = new Map(), files = []; let n = 0, cuts = [2, 9], puts = 0; const log = (...a) => console.log(...a);
const marks = []; { let at = 0; for (const s of TALK.split(/(?<=[.?!])\s+/)) { const from = Buffer.byteLength(TALK.slice(0, TALK.indexOf(s, at))); at = TALK.indexOf(s, at) + s.length; marks.push([from, from + Buffer.byteLength(s), marks.length * 4000, marks.length * 4000 + 3500]); } }
const thoughts = [];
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
    const got = { "GET /healthz": { name: "hub", ok: true }, "GET /v1/machines": { machines: [] }, "GET /v1/threads": { threads: [] }, "GET /v1/workspaces": { workspaces: [] }, "GET /v1/github/repos": { accounts: [], installations: [], repos: [], install_url: null, master_key: true, truncated: false }, "GET /v1/auth/options": { email: true, github: false }, "GET /v1/ideas": { ideas: url.search.includes("deleted") ? [] : [idea], next: null }, "GET /v1/ideas/id_1": idea, "GET /v1/ideas/id_1/talks": { talks: globalThis.talks ?? [] }, "GET /v1/ideas/id_1/thoughts": { thoughts }, "GET /v1/ideas/id_1/sketches": { sketches: [] }, "GET /v1/ideas/id_1/versions": { versions: [], next: null }, "GET /v1/ideas/id_1/ask": { thread_id: null, computer: null, computers: [] }, "GET /v1/ideas/id_1/files": { files: files.map(row), deleted: [], reader: false, arriving: [...uploads.values()].map(about) } }[on];
    if (on === "GET /v1/ideas/id_1/talks/it_1") return json({ ...globalThis.talks[0], body: TALK, sentences: marks });
    if (on === "POST /v1/ideas/id_1/thoughts") { const b = JSON.parse(await read(req)); const [s, e] = [marks[b.from - 1], marks[b.to - 1]]; const t = { id: `ih_${thoughts.length}`, talk_id: "it_1", talk_title: "Voice", words: Buffer.from(TALK).subarray(s[0], e[1]).toString(), start: s[0], end: e[1], said: [s[2], e[3]], by: me, created_at_ms: Date.now() }; thoughts.push(t); log("thought", t.words); return json(t, 201); }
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
  const page = await visit({ width: 1280, height: 860 }); log("keys", JSON.stringify(await page.evaluate(() => Object.keys(localStorage)))); log(JSON.stringify((await texts(page)).slice(0, 40))); await page.screenshot({ path: "out/0-home.png" });
  step = "idea"; await press(page, "Ideas").catch(() => {}); await press(page, "Talk it, then build it"); await says(page, "Files"); await page.screenshot({ path: "out/1-idea.png" });
  step = "film"; const film = crypto.randomBytes(1 << 20); fs.writeFileSync("film.mov", Buffer.concat(Array.from({ length: 200 }, (_, i) => { const b = Buffer.from(film); b.writeUInt32LE(i); return b; }))); const want = crypto.createHash("sha256").update(fs.readFileSync("film.mov")).digest("hex").slice(0, 16);
  const [chooser] = await Promise.all([page.waitForFileChooser({ timeout: 20000 }), press(page, "Add a file")]); const heap0 = (await page.metrics()).JSHeapUsedSize; await chooser.accept([path.resolve("film.mov")]);
  await sleep(1500); await page.screenshot({ path: "out/2-sending.png" }); await until("the film", () => files.length === 1, 120000); log("film", files[0]?.bytes.length, "same:", want === crypto.createHash("sha256").update(files[0]?.bytes ?? "").digest("hex").slice(0, 16), "heap MB", (heap0 / 1e6).toFixed(0), ((await page.metrics()).JSHeapUsedSize / 1e6).toFixed(0)); await says(page, "film.mov");
  step = "record"; await press(page, "Record a talk"); await says(page, "Recording 0:18"); await page.screenshot({ path: "out/3-recording.png" }); await press(page, "Stop recording"); await until("the talk", () => files.length === 2); await sleep(1500); await page.screenshot({ path: "out/4-recorded.png" });
  const talk = files[0]; talk.name = "Voice.webm"; step = "closed"; await press(page, "Record a talk"); await sleep(10500); await page.close({ runBeforeUnload: false }); await sleep(500); const left = [...uploads.values()][0]; log("closed after 10.5 s with", left?.got, "bytes kept, of about", Math.round((talk.bytes.length / 18.5) * 10.5)); fs.writeFileSync("out/closed", Buffer.concat(left.parts));
  step = "lost"; left.heard = Date.now() - 170000; const phone = await visit({ width: 390, height: 844, isMobile: true, hasTouch: true }); await press(phone, "Ideas").catch(() => {}); await press(phone, "Talk it, then build it"); await says(phone, "Being recorded on another page"); await says(phone, "Its page was closed", 20000); await place(phone, "Files"); await sleep(400); await phone.screenshot({ path: "out/5-lost-phone.png" });
  await press(phone, `Keep ${left.name}`); await until("kept", () => files.length === 3); await sleep(800); await phone.screenshot({ path: "out/6-kept-phone.png" });
  step = "play"; const sound = (p) => p.evaluate(() => (window.__audio ?? []).map((a) => ({ at: a.currentTime, d: String(a.duration), paused: a.paused, src: a.src.slice(-20) }))); await press(phone, "Play Voice.webm"); await sleep(2500); log("sound", JSON.stringify(await sound(phone))); await phone.screenshot({ path: "out/7-play-phone.png" });
  if (process.env.HEAR) {
    step = "hear"; talk.reading = { state: "done", done_ms: 1, total_ms: 1, why: null, talk_id: "it_1" }; globalThis.talks = [{ id: "it_1", title: "Voice", chars: TALK.length, by: me, created_at_ms: now }]; thoughts.push({ id: "ih_0", talk_id: "it_1", talk_title: "Voice", words: Buffer.from(TALK).subarray(marks[1][0], marks[1][1]).toString(), start: marks[1][0], end: marks[1][1], said: [marks[1][2], marks[1][3]], by: { ...me, agent: "teumi" }, created_at_ms: now });
    for (const [name, box] of [["desktop", { width: 1280, height: 860 }], ["phone", { width: 390, height: 844, isMobile: true, hasTouch: true }]]) {
      thoughts.length = 1; const p = await visit(box); await press(p, "Ideas").catch(() => {}); await press(p, "Talk it, then build it"); await press(p, "Hear it"); const t0 = Date.now(); await until("sound", async () => (await sound(p)).some((a) => !a.paused && a.at > 0), 10000); log(name, "hears a thought after", Date.now() - t0, "ms", JSON.stringify(await sound(p))); await sleep(700); await p.screenshot({ path: `out/8-thought-${name}.png` });
      await sleep(4500); log(name, "stopped by itself:", JSON.stringify(await sound(p))); await press(p, "Open the talk"); await says(p, "What if it just kept everything"); await sleep(500); await p.screenshot({ path: `out/9-talk-${name}.png` });
      const S = "What if it just kept everything, and I could walk back through it?"; const spot = await place(p, S); await p.mouse.move(spot.x, spot.y); await sleep(2000); await p.screenshot({ path: `out/9b-hover-${name}.png` }); await press(p, S); await sleep(1500); log(name, "a sentence:", JSON.stringify(await sound(p))); await p.screenshot({ path: `out/10-sentence-${name}.png` }); await press(p, "Keep as a thought"); await says(p, "Kept."); await p.screenshot({ path: `out/11-kept-${name}.png` }); await p.close();
    }
  }
} catch (e) { log("STOPPED at", step, String(e)); const pages = await browser.pages(); await pages.at(-1)?.screenshot({ path: "out/stopped.png" }).catch(() => {}); process.exitCode = 1; }
await browser.close(); server.close(); fs.rmSync("film.mov", { force: true }); setTimeout(() => process.exit(), 500);
