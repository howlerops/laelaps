// Ported from web/tests/transcript.spec.js and composer.spec.js: events stream into the transcript
// over the subscription; a prompt from the composer is sent with an idempotency key.
import { expect, open, test } from "nsh/test";
import { addHostedThread, appendEvent, example, machine as sharedMachine, sendPrompt, session, storage, tall, unique } from "./hubapi";

const APP = "../App.tsx";

async function openThread() {
  const machine = await sharedMachine();
  const title = unique("Transcript");
  const thread = (await addHostedThread(machine.machine_id, title)).thread_id;
  const app = await open(APP, { storage: storage(await session()), network: "live", ...tall });
  // The list loads after the tab opens, so wait for the row before pressing it.
  await app.waitFor(`id:session-${thread}`, { timeout: 15000 });
  await app.press(`id:session-${thread}`);
  await app.waitFor("label:Live", { timeout: 15000 });
  return { app, thread, title };
}

test("text, tool calls and runs update in place as events stream in", async () => {
  const { app, thread } = await openThread();
  const at = { task_id: (await sendPrompt(thread, "first prompt")).task_id, run_id: "run_t" };
  await appendEvent(thread, example("RunStarted", at));
  await app.waitFor("id:working", { timeout: 15000 });
  await appendEvent(thread, example("TextMessageStart", at));
  await appendEvent(thread, example("TextMessageContent", at));
  await app.waitFor("label:Agent: Adding the route now.", { timeout: 15000 });
  await appendEvent(thread, example("TextMessageContent", { ...at, event: { ...example("TextMessageContent").event, delta: " Done." } }));
  await app.waitFor("label:Agent: Adding the route now. Done.", { timeout: 15000 });
  await appendEvent(thread, example("TextMessageEnd", at));
  await appendEvent(thread, example("ToolCallStart", at));
  await app.waitFor("id:tool-tc_1", { timeout: 15000 });
  await appendEvent(thread, example("ToolCallEnd", at));
  // What it did stands on a page of its own, one line away.
  await app.waitFor("id:work-line", { timeout: 15000 });
  await app.press("id:work-line");
  await app.waitFor("id:step-row-1", { timeout: 15000 });
  await app.press("id:work-back");
  await app.waitFor("id:work-page", { state: "gone" });
  await appendEvent(thread, example("RunFinished", at));
  // The finished step is one line in the conversation.
  await app.waitFor("id:done-step-1", { timeout: 15000 });
  await app.waitFor("text:/^(Worked for .+|Done)$/", { timeout: 15000 });
});

test("an interrupt shows as needing you, then resolved; the run shows it is paused", async () => {
  const { app, thread } = await openThread();
  const at = { task_id: (await sendPrompt(thread, "first prompt")).task_id, run_id: "run_i" };
  await appendEvent(thread, example("RunStarted", at));
  const interrupt = example("Interrupt", at);
  await appendEvent(thread, interrupt);
  await app.waitFor(`id:approval-${interrupt.event.interrupt_id}`, { timeout: 15000 });
  await appendEvent(thread, example("RunFinished.interrupt", at));
  await app.waitFor("text:Waiting for you", { timeout: 15000 });
  await appendEvent(thread, example("InterruptResolved", { ...at, run_id: null }));
  await app.waitFor(`id:answered-${interrupt.event.interrupt_id}`, { timeout: 15000 });
});

test("a prompt from the composer reaches the thread and shows in the transcript", async () => {
  const { app } = await openThread();
  const text = unique("hello from the app");
  await app.type("id:composer", text);
  await app.press("id:send");
  await app.waitFor(`label:You: ${text}`, { timeout: 15000 });
  // It stands there once, and nothing under it says that it is still on its way.
  await app.waitFor("text:/^(Sending…|Sent\\.)$/", { state: "gone", timeout: 15000 });
  await app.waitFor(`label:Waiting to send: ${text}`, { state: "gone", timeout: 15000 });
  expect((await app.texts()).filter((shown) => shown === text).length).toBe(1);
});

test("an empty message is not sent", async () => {
  const { app } = await openThread();
  await app.press("id:send");
  await app.waitFor("label:Live");
  await app.waitFor("text:/^(Sent\\.|Queued|Sending)/", { state: "gone", timeout: 2000 });
});
