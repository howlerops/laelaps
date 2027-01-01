// Ported from web/tests/composer.spec.js ("Allow, Deny and Stop") and the inbox: an open approval
// on a running task shows in the inbox and in the transcript; answering it resolves it on the hub.
import { expect, open, test } from "nsh/test";
import {
  addHostedThread,
  appendEvent,
  example,
  interruptEvent,
  machine as sharedMachine,
  owner,
  sendPrompt,
  session,
  storage, tall,
  unique,
} from "./hubapi";

const APP = "../App.tsx";

/** A hosted thread on an online machine with a running task and an open approval `id`. */
async function approval(id: string, title: string) {
  const machine = await sharedMachine();
  const thread = (await addHostedThread(machine.machine_id, unique("Approvals"))).thread_id;
  const started = await sendPrompt(thread, "first prompt");
  await appendEvent(thread, example("RunStarted", { task_id: started.task_id, run_id: "run_a" }));
  await appendEvent(thread, interruptEvent(started.task_id, id, title));
  return { machine, thread, task: started.task_id };
}

async function pendingOf(thread: string): Promise<unknown[]> {
  const reply = await owner("GET", `/v1/threads/${thread}`);
  return reply.body?.pending_interrupts ?? reply.body?.thread?.pending_interrupts ?? [];
}

test("the home lists the question; the task asks it, and a yes answers it on the hub", async () => {
  const title = unique("Allow edit");
  const { thread } = await approval("int_a", title);
  const app = await open(APP, { storage: storage(await session()), network: "live", ...tall });
  // The row's line is the question, then where the task works.
  await app.waitFor(`text:/^${title}/`, { timeout: 15000 });
  await app.press(`id:open-${thread}`);
  await app.waitFor("id:answer-int_a-allow", { timeout: 15000 });
  // The question stands where a message is typed.
  expect(app.shows("id:composer")).toBe(false);
  await app.press("id:answer-int_a-allow");
  // The answer shows in the conversation; the "Sent: …" note over it goes then (Jan 1).
  await app.waitFor("id:answered-int_a", { timeout: 15000 });
  expect((await pendingOf(thread)).length).toBe(0);
  await app.waitFor("text:Sent: Yes, this once", { state: "gone", timeout: 15000 });
  await app.waitFor("id:answer-int_a-allow", { state: "gone", timeout: 15000 });
  await app.waitFor("id:composer", { timeout: 15000 });
});

test("No in the task answers with the reject option and shows it resolved", async () => {
  const title = unique("Deny edit");
  const { thread } = await approval("int_d", title);
  const app = await open(APP, { storage: storage(await session()), network: "live", ...tall });
  // The row's line is the question, then where the task works.
  await app.waitFor(`text:/^${title}/`, { timeout: 15000 });
  await app.press(`id:open-${thread}`);
  await app.waitFor("id:approval-int_d", { timeout: 15000 });
  await app.press("id:answer-int_d-reject");
  await app.waitFor("id:answered-int_d", { timeout: 15000 });
  await app.waitFor("text:/^No: /", { timeout: 15000 });
  expect((await pendingOf(thread)).length).toBe(0);
});

test("an approval someone else answered first says who", async () => {
  const title = unique("Raced edit");
  const { thread } = await approval("int_c", title);
  const app = await open(APP, { storage: storage(await session()), network: "live", width: 1440, height: 900 });
  await app.waitFor(`text:${title}`, { timeout: 15000 });
  await app.waitFor("id:answer-int_c-reject", { timeout: 15000 });
  const first = await owner("POST", `/v1/threads/${thread}/interrupts/int_c`, { outcome: { type: "selected", option_id: "allow" } });
  expect(first.status).toBe(200);
  await app.press("id:answer-int_c-reject");
  await app.waitFor("text:/^Already answered by /", { timeout: 15000 });
});
