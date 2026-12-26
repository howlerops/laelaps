import { mkdirSync, writeFileSync } from "node:fs";
import { chromium, devices, webkit } from "playwright";
import { pages } from "./gen.mjs";
const BASE = process.env.SKETCH, OUT = process.env.OUT;
mkdirSync(OUT, { recursive: true });
const wait = (ms) => new Promise((r) => setTimeout(r, ms));
const { defaultBrowserType: _a, ...iphone } = devices["iPhone 15"];
const { defaultBrowserType: _b, ...pixel } = devices["Pixel 7"];
const report = {};
const play = {
  form: async (f, shot) => {
    await f.getByRole("button", { name: /Pressure washer/ }).click();
    const taken = await f.getByText("Taken right now").isVisible();
    await shot("taken");
    if (await f.getByRole("button", { name: /All tools/ }).isVisible()) await f.getByRole("button", { name: /All tools/ }).click();
    await f.getByRole("button", { name: /Extension ladder/ }).click();
    const days = f.locator(".day:not([disabled]):not(.taken)");
    await days.nth(1).click();
    await days.nth(3).click();
    await f.getByRole("button", { name: /^Book it/ }).click();
    const asks = await f.getByText("Add your name").isVisible();
    await f.getByLabel("Your name").fill("Sam");
    await f.getByLabel("Phone number").fill("555 010 2233");
    await f.getByRole("button", { name: /^Book it/ }).click();
    const done = await f.getByText(/ladder is yours/).isVisible();
    await shot("booked");
    return { taken, asks, done };
  },
  dashboard: async (f, shot) => {
    await f.locator("#months button").first().click();
    const month = await f.locator("#tophead").textContent();
    await f.getByRole("button", { name: /Tile saw/i }).first().click();
    const card = await f.locator("dialog[open]").isVisible();
    await shot("tool");
    await f.locator("#close").click();
    return { month, card, closed: !(await f.locator("dialog[open]").isVisible()), late: await f.locator("#late").innerText() };
  },
  game: async (f, shot) => {
    await f.locator("#play").click();
    await wait(600);
    await shot("playing");
    for (let n = 0; n < 12; n += 1) {
      await f.locator("#tools button").nth(n % 3).click({ timeout: 1500 }).catch(() => {});
      await wait(500);
    }
    const score = await f.locator("#score").textContent();
    await f.locator("#end").waitFor({ state: "visible", timeout: 45000 });
    await wait(800);
    await shot("end");
    return { score, cheer: await f.locator("#cheer").textContent(), tally: await f.locator("#tally").textContent() };
  },
};
const jobs = [];
for (const [kind, engine, options] of [["iphone", webkit, iphone], ["android", chromium, pixel], ["desktop", chromium, { viewport: { width: 1440, height: 900 } }], ["small", chromium, { viewport: { width: 360, height: 640 }, hasTouch: true, isMobile: true }]]) {
  const browser = await engine.launch();
  for (const name of Object.keys(play))
    jobs.push((async () => {
      const context = await browser.newContext(options);
      const tab = await context.newPage();
      const errors = [];
      tab.on("console", (m) => m.type() === "error" && errors.push(m.text().slice(0, 200)));
      tab.on("pageerror", (e) => errors.push(`threw ${String(e).slice(0, 200)}`));
      const key = `${name}-${kind}`;
      const shot = (what) => tab.screenshot({ path: `${OUT}/${key}-${what}.png` });
      try {
        await tab.goto(`${BASE}/${pages[name].secret}`);
        await wait(500);
        await shot("first");
        const frame = tab.frames()[1];
        const wide = () => frame.evaluate(() => document.scrollingElement.scrollWidth - innerWidth);
        const over = [await wide()];
        const got = await play[name](tab.frameLocator("iframe"), shot);
        over.push(await wide());
        const link = await frame.evaluate(() => { const a = document.createElement("a"); a.href = "/pricing"; a.textContent = "x"; document.body.append(a); a.click(); return document.body.textContent.includes("links to other pages go nowhere"); });
        report[key] = { ...got, over, link, stayed: tab.url().endsWith(pages[name].secret), errors };
      } catch (e) {
        await shot("failed").catch(() => {});
        report[key] = { failed: String(e).slice(0, 400), errors };
      }
      await context.close();
    })());
}
await Promise.all(jobs);
const browser = await webkit.launch();
const tab = await (await browser.newContext(iphone)).newPage();
await tab.goto(`${BASE}/${"f".repeat(32)}`);
await tab.screenshot({ path: `${OUT}/off-iphone.png` });
await tab.goto(`${BASE}/${pages.form.secret}/1/${"a".repeat(32)}`);
await tab.screenshot({ path: `${OUT}/older-iphone.png` });
writeFileSync(`${OUT}/pages.json`, JSON.stringify(report, null, 1));
console.log(JSON.stringify(report, null, 1));
process.exit(0);
