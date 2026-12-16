// Ported from web/tests/composer.spec.js: while a task runs the app shows Stop, a message sent
// meanwhile waits behind it as a queued chip that Remove takes off the hub's queue, and Stop
// cancels the running task.
import { expect, open, test } from "nsh/test";
import { addHostedThread, appendEvent, example, machine as sharedMachine, sendPrompt, session, storage, unique } from "./hubapi";

const APP = "../App.tsx";

async function runningThread() {
  const machine = await sharedMachine();
  const thread = (await addHostedThread(machine.machine_id, unique("Composer"))).thread_id;
  const task = (await sendPrompt(thread, "first prompt")).task_id;
  await appendEvent(thread, example("RunStarted", { task_id: task, run_id: "run_c" }));
  const app = await open(APP, { storage: storage(await session()), network: "live" });
  await app.press("id:tab-sessions");
  await app.waitFor(`id:session-${thread}`, { timeout: 15000 });
  await app.press(`id:session-${thread}`);
  await app.waitFor("text:Live", { timeout: 15000 });
  await app.waitFor("text:Run: running", { timeout: 15000 });
  return { app, thread, task };
}

test("a message sent while a task runs waits as a queued chip that Remove takes off", async () => {
  const { app } = await runningThread();
  await app.waitFor("id:stop");
  const text = unique("second prompt");
  await app.type("id:composer", text);
  await app.press("id:send");
  await app.waitFor("text:Queued (1 ahead).", { timeout: 15000 });
  await app.waitFor(`text:Queued: ${text}`, { timeout: 15000 });
  const chip = (await app.requests()).find((r) => r.method === "POST" && r.url.endsWith("/prompts"));
  const queuedTask = JSON.parse(chip?.body ?? "{}").task_id;
  await app.press(`id:remove-${queuedTask}`);
  await app.waitFor(`text:Queued: ${text}`, { state: "gone", timeout: 15000 });
  const removal = (await app.requests()).find((r) => r.method === "DELETE" && r.url.endsWith(`/pending/${queuedTask}`));
  expect(removal !== undefined).toBe(true);
});

test("Stop cancels the running task", async () => {
  const { app, task } = await runningThread();
  await app.press("id:stop");
  await app.waitFor("text:/^(Stopping…|Could not stop)/", { timeout: 15000 });
  expect((await app.texts()).includes("Could not stop the run. Try again.")).toBe(false);
  const cancel = (await app.requests()).find((r) => r.method === "POST" && r.url.endsWith("/cancel"));
  expect(JSON.parse(cancel?.body ?? "{}").task_id).toBe(task);
});
