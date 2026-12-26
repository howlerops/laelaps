// Records with the app's own host module in Chrome with a fake microphone, then plays what it made and jumps.
import http from "node:http";
import fs from "node:fs";
import puppeteer from "puppeteer-core";
const files = new Map();
let limit = 0;
const server = http.createServer((req, res) => {
  const url = new URL(req.url, "http://x");
  if (url.pathname === "/") return res.setHeader("content-type", "text/html"), res.end("<!doctype html><body>");
  if (url.pathname === "/web-host.js") return res.setHeader("content-type", "text/javascript"), res.end(fs.readFileSync(new URL("./web-host.js", import.meta.url)));
  if (req.method === "PUT") {
    const chunks = [];
    req.on("data", (c) => chunks.push(c)).on("end", () => (files.set(url.pathname, Buffer.concat([files.get(url.pathname) ?? Buffer.alloc(0), ...chunks])), res.end("ok")));
    return;
  }
  if (req.method === "PATCH") {
    const chunks = [];
    req.on("data", (c) => chunks.push(c)).on("end", () => { const b = Buffer.concat(chunks); console.log("head", b.length, b.toString("hex")); b.copy(files.get(url.pathname)); res.end("ok"); });
    return;
  }
  const body = files.get(url.pathname);
  if (!body) return (res.statusCode = 404), res.end();
  const range = /bytes=(\d+)-(\d*)/.exec(req.headers.range ?? "");
  const type = url.searchParams.get("type");
  res.setHeader("content-type", type);
  res.setHeader("accept-ranges", "bytes");
  if (range) {
    const from = Number(range[1]), to = range[2] ? Number(range[2]) : body.length - 1;
    console.log("range", req.headers.range);
    res.writeHead(206, { "content-range": `bytes ${from}-${to}/${body.length}` });
    return res.end(body.subarray(from, to + 1));
  }
  res.end(body);
}).listen(8123);
const chrome = process.env.CHROME;
const browser = await puppeteer.launch({ executablePath: chrome, headless: true, args: ["--no-sandbox", "--use-fake-ui-for-media-stream", "--use-fake-device-for-media-stream", "--autoplay-policy=no-user-gesture-required"] });
console.log(await browser.version());
const page = await browser.newPage();
page.on("console", (m) => console.log("page:", m.text()));
await page.goto("http://localhost:8123/");
const seconds = Number(process.env.SECONDS_ ?? 45);
for (const force of [null, "audio/webm;codecs=opus", "audio/mp4;codecs=opus", "audio/mp4;codecs=mp4a.40.2"]) {
  const out = await page.evaluate(async (force, seconds) => {
    const known = ["audio/mp4;codecs=mp4a.40.2", "audio/webm;codecs=opus", "audio/mp4", "audio/mp4;codecs=opus"].map((t) => [t, MediaRecorder.isTypeSupported(t)]);
    if (force && !MediaRecorder.isTypeSupported(force)) return { force, unsupported: true, known };
    const { createHost } = await import("/web-host.js");
    const env = new Proxy(globalThis, { get: (t, k) => { if (k === "MediaRecorder" && force) { const M = t.MediaRecorder; const F = function (s, o) { return new M(s, { ...o, mimeType: force }); }; F.isTypeSupported = (x) => x === force; return F; } const v = t[k]; return typeof v === "function" && !/^[A-Z]/.test(String(k)) ? v.bind(t) : v; } });
    const host = await createHost({}, env);
    const got = await host.call("record.start", {});
    if (got.error) return { force, got };
    const name = `/rec-${force ? force.replace(/\W/g, "") : "auto"}`;
    let at = 0, levels = [], first = null;
    const t0 = performance.now();
    const pull = async () => {
      const now = await host.call("record.look", { id: got.id, from: at, to: at + 4 * 1024 * 1024 });
      levels.push(now.level);
      if (now.url) { first ??= performance.now() - t0; const b = await (await fetch(now.url)).blob(); await fetch(name, { method: "PUT", body: b }); at += b.size; }
      return now;
    };
    while (performance.now() - t0 < seconds * 1000) { await pull(); await new Promise((r) => setTimeout(r, 400)); }
    await host.call("record.stop", { id: got.id });
    const end = await pull();
    if (end.head) { const raw = Uint8Array.from(atob(end.head), (c) => c.charCodeAt(0)); await fetch(name, { method: "PATCH", body: raw }); }
    await host.call("record.close", { id: got.id });
    const src = `${name}?type=${encodeURIComponent(got.type.split(";")[0])}`;
    const tried = [];
    for (const trick of [false, true]) {
      const audio = new Audio(src + `&n=${trick}`);
      audio.preload = "metadata";
      const wait = (ev, ms = 8000) => new Promise((r) => { const t = setTimeout(() => r(`no ${ev}`), ms); audio.addEventListener(ev, () => (clearTimeout(t), r(ev)), { once: true }); audio.addEventListener("error", () => (clearTimeout(t), r(`error ${audio.error?.message}`)), { once: true }); });
      const meta = await wait("loadedmetadata");
      const d0 = audio.duration;
      if (trick) { audio.currentTime = 1e8; await wait("durationchange", 4000); await wait("seeked", 4000); }
      const s = performance.now();
      audio.currentTime = seconds * 0.6;
      const seeked = await wait("seeked");
      const took = Math.round(performance.now() - s);
      const at1 = audio.currentTime;
      await audio.play().catch((e) => tried.push(String(e)));
      await new Promise((r) => setTimeout(r, 1500));
      tried.push({ trick, meta, d0: String(d0), d1: String(audio.duration), seeked, took, at1, after: audio.currentTime });
      audio.pause();
    }
    return { force, type: got.type, size: at, first: Math.round(first), seconds: end.seconds, max: Math.max(...levels), tried, known };
  }, force, seconds);
  console.log(JSON.stringify(out, null, 1));
}
fs.mkdirSync("out", { recursive: true });
for (const [name, body] of files) fs.writeFileSync(`out${name}`, body);
await browser.close();
server.close();
