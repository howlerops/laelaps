// Ported from web/tests/pairing.spec.js ("session list"): machines with presence and their
// threads, refreshed without a reload. The phone home (headless) lists them in groups; a wide window
// (the browser) in the sidebar, under each machine. Both name a row's state on its dot.
import { expect, open, test } from "nsh/test";
import { addThread, machine as sharedMachine, session, setPresence, storage, tall, unique } from "./hubapi";

const APP = "../App.tsx";
type App = Awaited<ReturnType<typeof open>>;

/** What the dot `selector` says to a screen reader ("Online", "Working"). */
const said = (app: App, selector: string) => app.accessibility(selector)?.label ?? null;
const says = (app: App, selector: string, label: string) =>
  app.waitUntil(() => app.shows(selector) && said(app, selector) === label, { timeout: 15000 });

test("machines with presence and their threads; a session opens its transcript", async () => {
  const machine = await sharedMachine();
  const title = unique("Fix the build");
  const thread = await addThread(machine.machine_id, title, "running");
  const app = await open(APP, { storage: storage(await session()), network: "live", ...tall });
  await app.waitFor(`text:${machine.name}`, { timeout: 15000 });
  await says(app, `id:presence-${machine.machine_id}`, "Online");
  await app.waitFor(`id:session-${thread.thread_id}`, { timeout: 15000 });
  await app.waitFor(`text:${title}`);
  await says(app, `id:status-${thread.thread_id}`, "Working");
  await app.press(`id:session-${thread.thread_id}`);
  await app.waitFor("id:composer", { timeout: 15000 });
  await app.press("id:back");
  await app.waitFor(`id:session-${thread.thread_id}`);
  expect(said(app, `id:status-${thread.thread_id}`)).toBe("Working");
});

// Last in the file: it puts the shared machine to sleep.
test("a presence change and a new thread show up without a reload", async () => {
  const machine = await sharedMachine();
  const app = await open(APP, { storage: storage(await session()), network: "live", ...tall });
  await says(app, `id:presence-${machine.machine_id}`, "Online");
  await setPresence(machine.machine_id, "asleep");
  const title = unique("Later work");
  const thread = await addThread(machine.machine_id, title, "idle");
  await says(app, `id:presence-${machine.machine_id}`, "Asleep");
  await app.waitFor(`text:${title}`, { timeout: 15000 });
  await says(app, `id:status-${thread.thread_id}`, "Idle");
});
