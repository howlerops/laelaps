// Ported from web/tests/composer.spec.js: while a task runs the app shows Stop, a message sent
// meanwhile waits behind it as a queued chip that Remove takes off the hub's queue, and Stop
// cancels the running task.
import { expect, open, test } from "nsh/test";
import { addHostedThread, appendEvent, example, machine as sharedMachine, owner, sendPrompt, session, storage, tall, unique } from "./hubapi";

const APP = "../App.tsx";

async function runningThread() {
  const machine = await sharedMachine();
  const thread = (await addHostedThread(machine.machine_id, unique("Composer"))).thread_id;
  const task = (await sendPrompt(thread, "first prompt")).task_id;
  await appendEvent(thread, example("RunStarted", { task_id: task, run_id: "run_c" }));
  const app = await open(APP, { storage: storage(await session()), network: "live", ...tall });
  await app.waitFor(`id:session-${thread}`, { timeout: 15000 });
  await app.press(`id:session-${thread}`);
  await app.waitFor("label:Live", { timeout: 15000 });
  await app.waitFor("id:working", { timeout: 15000 });
  return { app, thread, task };
}

test("a message sent while a task runs waits as a queued chip that Remove takes off", async () => {
  const { app } = await runningThread();
  await app.waitFor("id:stop");
  const text = unique("second prompt");
  await app.type("id:composer", text);
  await app.press("id:send");
  await app.waitFor("text:Queued (1 ahead).", { timeout: 15000 });
  await app.waitFor(`label:Queued: ${text}`, { timeout: 15000 });
  const chip = (await app.requests()).find((r) => r.method === "POST" && r.url.endsWith("/prompts"));
  const queuedTask = JSON.parse(chip?.body ?? "{}").task_id;
  await app.press(`id:remove-${queuedTask}`);
  await app.waitFor(`label:Queued: ${text}`, { state: "gone", timeout: 15000 });
  const removal = (await app.requests()).find((r) => r.method === "DELETE" && r.url.endsWith(`/pending/${queuedTask}`));
  expect(removal !== undefined).toBe(true);
});

test("a waiting message the agent takes stands in the conversation once, and leaves the queue", async () => {
  const { app, thread, task } = await runningThread();
  const text = unique("use tabs");
  await app.type("id:composer", text);
  await app.press("id:send");
  await app.waitFor(`label:Queued: ${text}`, { timeout: 15000 });
  const body = JSON.parse((await app.requests()).find((r) => r.method === "POST" && r.url.endsWith("/prompts"))?.body ?? "{}");
  expect((await owner("POST", `/v1/threads/${thread}/pending/${body.task_id}/now`)).status).toBe(202);
  await app.waitFor(`label:On its way: ${text}`, { timeout: 15000 });
  expect(app.shows(`id:remove-${body.task_id}`)).toBe(false);
  await appendEvent(thread, {
    ...example("RunStarted", {}),
    task_id: null,
    run_id: null,
    event: { type: "Custom", name: "steer_delivered", value: { task_id: task, message_id: body.message_id, parts: body.parts, author: { kind: "user", id: "usr_1" } } },
  });
  await app.waitFor(`id:msg-${body.message_id}`, { timeout: 15000 });
  await app.waitFor(`label:On its way: ${text}`, { state: "gone", timeout: 15000 });
  // Its run goes on, and the line under the box went with the wait.
  await app.waitFor("id:working");
  expect(app.shows("text:Queued (1 ahead).")).toBe(false);
});

test("Stop cancels the running task, and the page says Stopped as soon as it has", async () => {
  const { app, thread, task } = await runningThread();
  await app.press("id:stop");
  await app.waitFor("text:/^(Stopping…|Couldn't stop)/", { timeout: 15000 });
  expect((await app.texts()).includes("Couldn't stop it. Try again.")).toBe(false);
  const cancel = (await app.requests()).find((r) => r.method === "POST" && r.url.endsWith("/cancel"));
  expect(JSON.parse(cancel?.body ?? "{}").task_id).toBe(task);
  // The runner ends it. The page has it from the task itself: not Done until the list of tasks is
  // read again, and nothing says Stopping any more.
  await appendEvent(thread, { ...example("RunStarted", { task_id: task, run_id: "run_c" }), event: { type: "RunError", reason: "cancelled", message: "stopped" } });
  await app.waitFor("id:working", { state: "gone", timeout: 15000 });
  const texts = await app.texts();
  expect(texts).toContain("Stopped");
  expect(texts.includes("Done") || texts.includes("Stopping…")).toBe(false);
});

test("an agent that stopped by itself is told in plain words, and the message goes again with one press", async () => {
  const { app, thread, task } = await runningThread();
  await appendEvent(thread, {
    ...example("RunStarted", { task_id: task, run_id: "run_c" }),
    event: { type: "RunError", reason: "error", code: "harness_missing", message: "harness_missing: the agent's session ended before it answered this: the agent stopped. Send it again to try once more." },
  });
  await app.waitFor("id:run-failed", { timeout: 15000 });
  const texts = await app.texts();
  expect(texts.some((text) => text.endsWith("stopped by itself"))).toBe(true);
  expect(texts).toContain("Failed");
  // Its own words would only say the same again.
  expect(texts.some((text) => text.includes("session ended"))).toBe(false);
  await app.press("id:send-again");
  await app.waitFor("id:run-failed", { timeout: 15000 });
  await app.waitFor("id:send-again", { state: "gone", timeout: 15000 });
  const again = (await app.requests()).find((r) => r.method === "POST" && r.url.endsWith("/prompts"));
  expect(JSON.parse(again?.body ?? "{}").parts).toEqual([{ type: "text", text: "first prompt" }]);
});

test("a task whose cloud copy was archived says so, shows no machine id, and starts again in a new copy", async () => {
  const copy = `mch_ws_${"0f".repeat(12)}`;
  const thread = (await addHostedThread(copy, unique("Gone"))).thread_id;
  await sendPrompt(thread, "add a footer");
  const app = await open(APP, { storage: storage(await session()), network: "live", ...tall });
  await app.waitFor(`id:session-${thread}`, { timeout: 15000 });
  await app.press(`id:session-${thread}`);
  await app.waitFor("text:Its copy is gone", { timeout: 15000 });
  await app.waitFor("id:step-retry");
  expect((await app.texts()).some((text) => text.includes("mch_ws_"))).toBe(false);
  // Its list of copies was asked for once, not again and again.
  const lists = async () => (await app.requests()).filter((r) => r.method === "GET" && r.url.endsWith("/v1/workspaces")).length;
  const before = await lists();
  await app.press("id:step-retry");
  await app.waitFor("id:copy-gone", { timeout: 15000 });
  expect((await lists()) - before <= 2).toBe(true);
  expect(app.shows("id:send-again")).toBe(false);
  await app.press("id:copy-gone-again");
  await app.waitFor("id:copy-gone", { state: "gone", timeout: 15000 });
  expect((await app.texts()).some((text) => text.includes("mch_ws_"))).toBe(false);
});
