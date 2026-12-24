// Draws the proposed screens (mock/) in both themes. CI only: node mocks.mjs <out dir>
import fs from "node:fs";
import http from "node:http";
import path from "node:path";
import { chromium } from "playwright-core";
const out = process.argv[2];
fs.mkdirSync(out, { recursive: true });
const types = { ".html": "text/html", ".js": "text/javascript", ".woff2": "font/woff2", ".png": "image/png", ".jpg": "image/jpeg" };
const server = http.createServer((req, res) => {
  const p = new URL(req.url, "http://x").pathname;
  const file = p.startsWith("/fonts/") ? path.join("../ui", p) : path.join(".", p.endsWith("/") ? `${p}index.html` : p);
  if (!fs.existsSync(file)) return res.writeHead(404).end();
  res.writeHead(200, { "content-type": types[path.extname(file)] ?? "application/octet-stream" });
  fs.createReadStream(file).pipe(res);
});
await new Promise((r) => server.listen(4174, "127.0.0.1", r));
const browser = await chromium.launch({ channel: "chrome", args: ["--no-sandbox"] });
const names = ["signin", "first", "claude", "home", "empty", "down", "new", "starting", "working", "ask", "done", "failed", "computer", "terminal", "review", "desk-home", "desk-done", "b-home", "b-ask", "b-done"];
const report = [];
await Promise.all(names.flatMap((s) => ["dark", "light"].map(async (t) => {
  const desk = s.startsWith("desk");
  const page = await browser.newPage({ viewport: desk ? { width: 1280, height: 800 } : { width: 390, height: 844 }, deviceScaleFactor: desk ? 1.5 : 2 });
  page.on("pageerror", (e) => report.push(`${s}: ${e.message}`));
  await page.goto(`http://127.0.0.1:4174/mock/?s=${s}&t=${t}`);
  await page.evaluate(() => document.fonts.ready);
  const clipped = await page.evaluate(() => [...document.querySelectorAll(".scr")].map((e) => e.scrollHeight - e.clientHeight).filter((d) => d > 1));
  if (clipped.length) report.push(`${s} ${t}: cut by ${clipped}`);
  await page.screenshot({ path: path.join(out, `new-${s}-${t}.png`) });
  await page.close();
})));
fs.mkdirSync("page/img", { recursive: true });
for (const f of fs.readdirSync(out).filter((f) => f.startsWith("new-"))) fs.copyFileSync(path.join(out, f), path.join("page/img", f));
// The review page itself, once there is one: phone and pane widths, both themes.
if (fs.existsSync("page/index.html")) for (const [w, t] of [[390, "light"], [390, "dark"], [1100, "light"], [1100, "dark"]]) {
  const page = await browser.newPage({ viewport: { width: w, height: 900 }, colorScheme: t });
  page.on("pageerror", (e) => report.push(`page: ${e.message}`));
  await page.goto("http://127.0.0.1:4174/page/");
  await page.waitForTimeout(800);
  const wide = await page.evaluate(() => document.documentElement.scrollWidth - innerWidth);
  if (wide > 0) report.push(`page ${w}: ${wide}px too wide`);
  const h = await page.evaluate(() => document.documentElement.scrollHeight);
  for (let y = 0, i = 0; y < h && i < 9; y += 1800, i++) {
    await page.setViewportSize({ width: w, height: 1800 }); await page.evaluate((v) => scrollTo(0, v), y); await page.waitForTimeout(250);
    await page.screenshot({ path: path.join(out, `page-${w}-${t}-${i}.jpg`), type: "jpeg", quality: 55 });
  }
  await page.close();
}
fs.writeFileSync(path.join(out, "mock-report.txt"), report.join("\n"));
await browser.close(); server.close();
