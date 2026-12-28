// The hound's trail (docs/ux/standard.md §4): it runs beside the words of what is on its way, one at a
// time, and stops with it. In a terminal the words stand alone.
import { expect, open, test } from "nsh/test";

const start = async (environment: Record<string, unknown> = {}) => {
  const app = await open("./TrailAlone.tsx", { width: 700, height: 700, ...environment });
  await app.waitFor("id:ready");
  return { app, drawn: app.shows("text:Idiom: drawn") ? 1 : 0 };
};

test("the trail runs beside each step before the agent is at work, and beside no other", async () => {
  const { app, drawn } = await start();
  expect(app.count("id:trail")).toBe(0);
  for (const key of ["sending", "waking", "connecting", "starting"]) {
    await app.press(`id:${key}`);
    await app.waitFor(`id:step-${key}`);
    expect(app.count("id:trail")).toBe(drawn);
  }
  for (const key of ["waiting", "running", "thinking"]) {
    await app.press(`id:${key}`);
    await app.waitFor(`id:step-${key}`);
    expect(app.count("id:trail")).toBe(0);
  }
});

test("a late step stands still and keeps its words, what is wrong and what to do", async () => {
  const { app, drawn } = await start();
  await app.press("id:waking");
  expect(app.count("id:trail")).toBe(drawn);
  await app.press("id:late");
  await app.waitFor("text:It is late.");
  expect(app.count("id:trail")).toBe(0);
  expect(app.count("id:step-waking")).toBe(1);
  expect(app.count("id:step-retry")).toBe(1);
});

test("while the page itself reconnects, the step stands still: the foot has the trail", async () => {
  const { app, drawn } = await start();
  await app.press("id:starting");
  await app.press("id:line");
  expect(app.count("id:trail")).toBe(0);
  await app.press("id:line");
  expect(app.count("id:trail")).toBe(drawn);
});

test("getting ready has one trail, whichever step it is on", async () => {
  const { app, drawn } = await start();
  for (let i = 0; i < 3; i++) {
    await app.press("id:ready");
    await app.waitFor("text:Connecting to it");
    expect(app.count("id:trail")).toBe(drawn);
  }
});

test("it is for the eye only, and takes the same room when the system asks for less motion", async () => {
  for (const reducedMotion of [false, true]) {
    const { app, drawn } = await start({ reducedMotion });
    if (!drawn) return;
    await app.press("id:connecting");
    await app.waitFor("id:trail");
    expect(app.accessibility("id:trail")).toBe(null);
    expect(app.layout("id:trail")).toMatchObject({ width: 25, height: 4 });
  }
});

const HUB = "https://hub.test";
const SESSION = JSON.stringify({ token: "t", user: { id: "u", display_name: "Ada" }, org: { id: "o", name: "Lab" }, role: "owner" });
/** A task's page whose subscription the hub refuses with `status`. */
const task = async (status: number) => {
  const app = await open("../App.tsx", {
    storage: { "sm.hub": HUB, "sm.session": SESSION },
    network: {
      [`GET ${HUB}/v1/machines`]: { body: { machines: [{ machine_id: "m_1", name: "laptop", presence: { state: "online" } }] } },
      [`GET ${HUB}/v1/threads`]: { body: { threads: [{ thread_id: "th_1", title: "website", machine_id: "m_1", status: "idle" }] } },
      [`GET ${HUB}/v1/threads/th_1`]: { status, body: { error: "no", message: "no" } },
      [`POST ${HUB}/v1/threads/th_1/subscribe-ticket`]: { status, body: { error: "no", message: "no" } },
    },
    width: 1440,
    height: 900,
  });
  await app.waitFor("id:session-th_1");
  await app.press("id:session-th_1");
  await app.waitFor("id:standing");
  return app;
};

test("a task that can't be reached yet says so at its foot, with the trail; a deleted one stands still", async () => {
  const trying = await task(503);
  await trying.waitFor("text:Reconnecting…");
  expect(trying.count("id:connecting-trail")).toBe((await start()).drawn);
  const gone = await task(404);
  await gone.waitFor("text:This task was not found");
  expect(gone.count("id:connecting-trail")).toBe(0);
});
