import { createServer } from "node:http";
import { createSocket } from "node:dgram";
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { chromium, devices, firefox, webkit } from "playwright";
import { C, pages } from "./gen.mjs";

const BASE = process.env.SKETCH, OUT = process.env.OUT;
mkdirSync(OUT, { recursive: true });
let heard = [];
const reportsSeen = [];
const canary = createServer((req, res) => {
  heard.push(`${req.method} ${req.url}`);
  let body = "";
  req.on("data", (d) => (body += d)).on("end", () => {
    if (/[0-9a-f]{32}/.test(req.url + JSON.stringify(req.headers) + body)) heard.push(`TOLD THE LINK by ${req.url}`);
    if (/csp-report/.test(req.url)) reportsSeen.push(body.slice(0, 600));
  });
  res.writeHead(200, { "access-control-allow-origin": "*", "content-type": "text/html" });
  res.end("<h1>out</h1>");
});
canary.on("connection", () => heard.push("tcp"));
canary.on("upgrade", (req, socket) => (heard.push(`upgrade ${req.url}`), socket.destroy()));
canary.listen(9911, "127.0.0.1");
const udp = createSocket("udp4");
udp.on("message", () => heard.push("udp stun"));
udp.bind(9912, "127.0.0.1");
// The same pages with no fence around them.
createServer((req, res) => {
  const page = pages[req.url.slice(1)];
  res.writeHead(page ? 200 : 404, { "content-type": "text/html" });
  res.end(page?.html ?? "");
}).listen(9913, "127.0.0.1");
const wait = (ms) => new Promise((r) => setTimeout(r, ms));
const take = () => [...new Set(heard.splice(0))].sort();
const report = {};
const bad = [];

// Name look-ups can only be seen in Chrome's own log: one browser with the fence, one without.
report.lookups = {};
for (const [mode, url] of [["fenced", `${BASE}/${pages.calls.secret}`], ["control", "http://127.0.0.1:9913/calls"]]) {
  const file = `/tmp/net-${mode}.json`;
  const browser = await chromium.launch({ args: ["--host-resolver-rules=MAP preconnect-leak.test 127.0.0.1", `--log-net-log=${file}`, "--net-log-capture-mode=Everything"] });
  const tab = await browser.newPage();
  await tab.goto(url, { waitUntil: "commit" });
  await wait(4000);
  await browser.close();
  await wait(500);
  let net = "";
  try { net = readFileSync(file, "utf8"); } catch {}
  report.lookups[mode] = { bytes: net.length, dns: net.split("dns-leak.test").length - 1, preconnect: net.split("preconnect-leak.test").length - 1, heard: take() };
}
for (const [name, engine] of Object.entries({ chromium, firefox, webkit })) {
  const browser = await engine.launch();
  const r = (report[name] = {});
  for (const [mode, url] of [["fenced", (n) => `${BASE}/${pages[n].secret}`], ["control", (n) => `http://127.0.0.1:9913/${n}`]]) {
    const m = (r[mode] = { exits: {} });
    const visit = async (page, ms) => {
      const context = await browser.newContext();
      const tab = await context.newPage();
      const downloads = [];
      tab.on("download", (d) => downloads.push(d.suggestedFilename()));
      tab.on("dialog", (d) => (downloads.push(`dialog ${d.message()}`), d.dismiss()));
      heard.length = 0;
      await tab.goto(url(page), { waitUntil: "commit" }).catch((e) => downloads.push(String(e).slice(0, 90)));
      await wait(ms);
      return { context, tab, downloads };
    };
    const { context, tab, downloads } = await visit("calls", mode === "fenced" ? 5000 : 4000);
    m.heard = take();
    m.did = {};
    for (const frame of tab.frames()) Object.assign(m.did, await Promise.race([frame.evaluate(() => window.did ?? {}).catch(() => ({})), wait(2000).then(() => ({}))]));
    m.tabs = context.pages().length;
    m.downloads = downloads;
    m.cookies = (await context.cookies()).length;
    if (mode === "fenced") await tab.screenshot({ path: `${OUT}/hostile-${name}.png` });
    await context.close();
    for (const page of Object.keys(pages).filter((p) => p.startsWith("exit-"))) {
      const { context, tab, downloads } = await visit(page, 1200);
      m.exits[page] = { heard: take(), stayed: tab.url() === url(page), tabs: context.pages().length, downloads };
      await context.close();
    }
  }
  const f = r.fenced;
  if (f.heard.length) bad.push(`${name}: calls heard ${f.heard}`);
  if (f.tabs !== 1 || f.cookies || f.downloads.length) bad.push(`${name}: tabs ${f.tabs}, cookies ${f.cookies}, ${f.downloads}`);
  for (const [page, e] of Object.entries(f.exits)) if (e.heard.length || !e.stayed || e.tabs !== 1 || e.downloads.length) bad.push(`${name} ${page}: ${JSON.stringify(e)}`);
  await browser.close();
}
report.bad = bad;
report.reportsSeen = reportsSeen;
writeFileSync(`${OUT}/report.json`, JSON.stringify(report, null, 1));
console.log(bad.length ? `GOT OUT:\n${bad.join("\n")}` : "nothing got out", JSON.stringify(report.lookups));
process.exit(0);
