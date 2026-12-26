// How fast and how exactly Chrome jumps in long sounds of each kind. The tone says where it is: 300 Hz + 1 Hz per second.
import http from "node:http"; import fs from "node:fs"; import puppeteer from "puppeteer-core";
let sent = 0, asks = 0;
const types = { webm: "audio/webm", mp4: "audio/mp4", m4a: "audio/mp4", mp3: "audio/mpeg", wav: "audio/wav", ogg: "audio/ogg" };
http.createServer((req, res) => {
  const path = new URL(req.url, "http://x").pathname;
  if (path === "/") return res.setHeader("content-type", "text/html"), res.end("<!doctype html><body>");
  const file = `long${path}`; if (!fs.existsSync(file)) return (res.statusCode = 404), res.end();
  const size = fs.statSync(file).size; const r = /bytes=(\d+)-(\d*)/.exec(req.headers.range ?? "bytes=0-");
  const from = Number(r[1]), to = r[2] ? Number(r[2]) : size - 1; asks++;
  res.writeHead(req.headers.range ? 206 : 200, { "content-type": types[path.split(".").pop()], "accept-ranges": "bytes", "content-length": to - from + 1, ...(req.headers.range ? { "content-range": `bytes ${from}-${to}/${size}` } : {}) });
  // About 20 Mbit/s, as a home line.
  const f = fs.createReadStream(file, { start: from, end: to, highWaterMark: 64 * 1024 });
  f.on("data", (c) => { sent += c.length; f.pause(); res.write(c); setTimeout(() => f.resume(), 25); }).on("end", () => res.end()); res.on("close", () => f.destroy());
}).listen(8124);
const browser = await puppeteer.launch({ executablePath: process.env.CHROME, headless: true, protocolTimeout: 120000, args: ["--no-sandbox", "--autoplay-policy=no-user-gesture-required"] });
for (const name of fs.readdirSync("long").sort()) {
  const page = await browser.newPage(); await page.goto("http://localhost:8124/"); sent = asks = 0;
  const out = await page.evaluate(async (name) => {
    const a = new Audio(`/${name}`); a.preload = "metadata"; a.crossOrigin = "anonymous";
    const once = (ev, ms) => new Promise((r) => { const t = setTimeout(() => r(`no ${ev}`), ms); a.addEventListener(ev, () => (clearTimeout(t), r(ev)), { once: true }); a.addEventListener("error", () => (clearTimeout(t), r(`error ${a.error?.message}`)), { once: true }); });
    const t0 = performance.now(); const meta = await once("loadedmetadata", 20000); const t1 = performance.now();
    const ctx = new AudioContext(); const an = ctx.createAnalyser(); an.fftSize = 32768; ctx.createMediaElementSource(a).connect(an); an.connect(ctx.destination);
    const out = [];
    for (const want of [1800, 300, 2500]) {
      const s = performance.now(); a.currentTime = want; const seeked = await once("seeked", 30000); const took = Math.round(performance.now() - s);
      await a.play().catch(() => {}); await new Promise((r) => setTimeout(r, 1600));
      const bins = new Float32Array(an.frequencyBinCount); an.getFloatFrequencyData(bins); const at = a.currentTime; a.pause();
      const top = bins.indexOf(Math.max(...bins)) * ctx.sampleRate / an.fftSize;
      out.push({ want, seeked, took, says: +at.toFixed(1), hears: +(top - 300).toFixed(1) });
    }
    return { name, meta, metaMs: Math.round(t1 - t0), duration: String(a.duration), out };
  }, name).catch((e) => String(e));
  console.log(JSON.stringify(out), "sent MB", (sent / 1e6).toFixed(1), "asks", asks, "of", (fs.statSync(`long/${name}`).size / 1e6).toFixed(1)); await page.close();
}
await browser.close(); process.exit(0);
