// Ported from web/tests/transcript.spec.js and composer.spec.js: events stream into the transcript
// over the subscription; a prompt from the composer is sent with an idempotency key.
import { open, test } from "nsh/test";
import { addHostedThread, appendEvent, example, machine as sharedMachine, sendPrompt, session, storage, unique } from "./hubapi";

const APP = "../App.tsx";

async function openThread() {
  const machine = await sharedMachine();
  const title = unique("Transcript");
  const thread = (await addHostedThread(machine.machine_id, title)).thread_id;
  const app = await open(APP, { storage: storage(await session()), network: "live" });
  await app.press("id:tab-sessions");
  // The list loads after the tab opens, so wait for the row before pressing it.
  await app.waitFor(`id:session-${thread}`, { timeout: 15000 });
  await app.press(`id:session-${thread}`);
  await app.waitFor("text:Live", { timeout: 15000 });
  return { app, thread, title };
}

test("text, tool calls and runs update in place as events stream in", async () => {
  const { app, thread } = await openThread();
  const at = { task_id: (await sendPrompt(thread, "first prompt")).task_id, run_id: "run_t" };
  await appendEvent(thread, example("RunStarted", at));
  await app.waitFor("text:Run: running", { timeout: 15000 });
  await appendEvent(thread, example("TextMessageStart", at));
  await appendEvent(thread, example("TextMessageContent", at));
  await app.waitFor("text:Agent: Adding the route now.", { timeout: 15000 });
  await appendEvent(thread, example("TextMessageContent", { ...at, event: { ...example("TextMessageContent").event, delta: " Done." } }));
  await app.waitFor("text:Agent: Adding the route now. Done.", { timeout: 15000 });
  await appendEvent(thread, example("TextMessageEnd", at));
  await appendEvent(thread, example("ToolCallStart", at));
  await app.waitFor("text:/^Tool /", { timeout: 15000 });
  await appendEvent(thread, example("ToolCallEnd", at));
  await appendEvent(thread, example("RunFinished", at));
  await app.waitFor("text:Run: finished", { timeout: 15000 });
});

test("an interrupt shows as needing you, then resolved; the run shows it is paused", async () => {
  const { app, thread } = await openThread();
  const at = { task_id: (await sendPrompt(thread, "first prompt")).task_id, run_id: "run_i" };
  await appendEvent(thread, example("RunStarted", at));
  const interrupt = example("Interrupt", at);
  await appendEvent(thread, interrupt);
  await app.waitFor(`text:${interrupt.event.title}: needs you`, { timeout: 15000 });
  await appendEvent(thread, example("RunFinished.interrupt", at));
  await app.waitFor("text:Run paused: waiting for you", { timeout: 15000 });
  await appendEvent(thread, example("InterruptResolved", { ...at, run_id: null }));
  await app.waitFor(`text:/^${interrupt.event.title.replace(/[?.]/g, "\\$&")}: (Allow|Deny|resolved)$/`, { timeout: 15000 });
});

test("a prompt from the composer reaches the thread and shows in the transcript", async () => {
  const { app } = await openThread();
  const text = unique("hello from the app");
  await app.type("id:composer", text);
  await app.press("id:send");
  await app.waitFor("text:/^(Sent\\.|Queued)/", { timeout: 15000 });
  await app.waitFor(`text:You: ${text}`, { timeout: 15000 });
});

test("an empty message is not sent", async () => {
  const { app } = await openThread();
  await app.press("id:send");
  await app.waitFor("text:Live");
  await app.waitFor("text:/^(Sent\\.|Queued|Sending)/", { state: "gone", timeout: 2000 });
});
