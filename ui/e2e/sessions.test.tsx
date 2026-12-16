// Ported from web/tests/pairing.spec.js ("session list"): machines with presence and their
// threads, refreshed without a reload.
import { open, test } from "nsh/test";
import { addThread, machine as sharedMachine, session, setPresence, storage, unique } from "./hubapi";

const APP = "../App.tsx";

test("machines with presence and their threads; a session opens its transcript", async () => {
  const machine = await sharedMachine();
  const title = unique("Fix the build");
  const thread = await addThread(machine.machine_id, title, "running");
  const app = await open(APP, { storage: storage(await session()), network: "live" });
  await app.press("id:tab-machines");
  await app.waitFor(`text:/^${machine.name}: online/`, { timeout: 15000 });
  await app.press("id:tab-sessions");
  await app.waitFor(`text:${title} · ${machine.name} (online) · running`, { timeout: 15000 });
  await app.press(`id:session-${thread.thread_id}`);
  await app.waitFor("id:composer", { timeout: 15000 });
  await app.press("id:back");
  await app.waitFor(`text:${title} · ${machine.name} (online) · running`);
});

// Last in the file: it puts the shared machine to sleep.
test("a presence change and a new thread show up without a reload", async () => {
  const machine = await sharedMachine();
  const app = await open(APP, { storage: storage(await session()), network: "live" });
  await app.press("id:tab-machines");
  await app.waitFor(`text:/^${machine.name}: online/`, { timeout: 15000 });
  await setPresence(machine.machine_id, "asleep");
  const title = unique("Later work");
  await addThread(machine.machine_id, title, "idle");
  await app.waitFor(`text:/^${machine.name}: asleep/`, { timeout: 15000 });
  await app.press("id:tab-sessions");
  await app.waitFor(`text:${title} · ${machine.name} (asleep) · idle`, { timeout: 15000 });
});
