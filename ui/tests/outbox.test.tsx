// The composer's outbox (ui/outbox.ts) against a stub hub: a message survives a failed send and
// a restart, every retry carries the same Idempotency-Key, and a refused one stays to discard.
import { expect, open, test } from "nsh/test";

const APP = "../App.tsx";
const HUB = "https://hub.test";
const SESSION = JSON.stringify({ token: "t", user: { id: "u", display_name: "Ada" }, org: { id: "o", name: "Lab" }, role: "owner" });
const thread = { thread_id: "th_1", title: "Fix login", machine_id: "m_1", status: "idle" };

type Req = { method: string; url: string; headers: Record<string, string>; body?: string | null };

function hub(prompts: (request: Req) => { status?: number; body?: unknown; error?: string; delay?: number }) {
  return {
    [`GET ${HUB}/v1/machines`]: { body: { machines: [{ machine_id: "m_1", name: "laptop", presence: { state: "online" } }] } },
    [`GET ${HUB}/v1/threads`]: { body: { threads: [thread] } },
    [`GET ${HUB}/v1/threads/th_1`]: { body: thread },
    [`POST ${HUB}/v1/threads/th_1/subscribe-ticket`]: { body: { ticket: "tkt" } },
    [`POST ${HUB}/v1/threads/th_1/prompts`]: prompts,
  };
}

const storage = (extra: Record<string, string> = {}) => ({ "sm.hub": HUB, "sm.session": SESSION, ...extra });

async function openThread(app: Awaited<ReturnType<typeof open>>) {
  await app.waitFor("id:session-th_1");
  await app.press("id:session-th_1");
  await app.waitFor("text:Fix login");
}

const promptCalls = (requests: Req[]) => requests.filter((r) => r.method === "POST" && r.url.endsWith("/prompts"));
const keyOf = (r: Req) => r.headers["idempotency-key"];

test("a send that fails waits in the outbox and goes again with the same key", async () => {
  // Offline until the test has seen the message waiting: the outbox retries every few seconds,
  // and a retry that lands first would take the message off the screen before the test looks.
  let online = false;
  const app = await open(APP, {
    storage: storage(),
    network: hub(() => (online ? { status: 202, body: { status: "accepted" } } : { error: "offline" })),
  });
  await openThread(app);
  await app.type("id:composer", "hello there");
  await app.press("id:send");
  await app.waitFor("text:Waiting to send. It goes as soon as you are back online.");
  await app.waitFor("label:Waiting to send: hello there");
  online = true;
  await app.waitFor("label:Waiting to send: hello there", { state: "gone", timeout: 15000 });
  const sent = promptCalls((await app.requests()) as Req[]);
  expect(sent.length).toBeGreaterThanOrEqual(2);
  expect(new Set(sent.map(keyOf)).size).toBe(1);
  expect(JSON.parse(sent[sent.length - 1].body ?? "{}").parts[0].text).toBe("hello there");
  expect((await app.storage())["sm.outbox"]).toBe("[]");
});

test("a waiting message survives a restart and is sent when the app opens again", async () => {
  const first = await open(APP, { storage: storage(), network: hub(() => ({ error: "offline" })) });
  await openThread(first);
  await first.type("id:composer", "after restart");
  await first.press("id:send");
  await first.waitFor("label:Waiting to send: after restart");
  const kept = (await first.storage())["sm.outbox"];
  const [entry] = JSON.parse(kept);
  expect(entry.preview).toBe("after restart");

  const second = await open(APP, { storage: storage({ "sm.outbox": kept }), network: hub(() => ({ status: 202, body: { status: "accepted" } })) });
  await second.waitFor("id:account");
  await openThread(second);
  await second.waitFor("label:Waiting to send: after restart", { state: "gone", timeout: 15000 });
  const sent = promptCalls((await second.requests()) as Req[]);
  expect(sent.length).toBe(1);
  expect(keyOf(sent[0])).toBe(entry.key);
});

test("a message the hub refuses stays marked until it is discarded", async () => {
  const app = await open(APP, { storage: storage(), network: hub(() => ({ status: 422, body: { error: "invalid_parts" } })) });
  await openThread(app);
  await app.type("id:composer", "bad one");
  await app.press("id:send");
  await app.waitFor("text:That didn't go through (422).");
  await app.waitFor("label:Failed (422 invalid_parts): bad one");
  const [entry] = JSON.parse((await app.storage())["sm.outbox"]);
  await app.press(`id:discard-${entry.key}`);
  await app.waitFor("label:Failed (422 invalid_parts): bad one", { state: "gone" });
  expect((await app.storage())["sm.outbox"]).toBe("[]");
  expect(promptCalls((await app.requests()) as Req[]).length).toBe(1);
});

test("signing out forgets the waiting messages", async () => {
  const app = await open(APP, { storage: storage(), network: { ...hub(() => ({ error: "offline" })), [`DELETE ${HUB}/v1/auth/sessions/current`]: { status: 204 } } });
  await openThread(app);
  await app.type("id:composer", "never mind");
  await app.press("id:send");
  await app.waitFor("label:Waiting to send: never mind");
  await app.press("id:back");
  await app.press("id:account");
  await app.press("id:signout");
  await app.waitFor("text:Email me a link");
  expect((await app.storage())["sm.outbox"]).toBe("[]");
});

// Dec 30: while a sleeping copy woke, the hub had the message at once and answered only after the wake.
// The page said "Your message hasn't reached Laelaps yet" under the message itself.
test("a message the conversation shows has arrived, though the hub's answer is still to come", async () => {
  const said = (n: number) => ({ id: `user:msg_${n}`, kind: "user", key: `msg_${n}`, seq: n, taskId: `tk_${n}`, at: new Date(Date.now() - 40_000).toISOString(), text: "hello there" });
  const saved = JSON.stringify({ items: [said(1)], states: {}, task: "tk_1", lastSeq: 1 });
  const entry = { key: "idk_1", thread_id: "th_1", body: { task_id: "tk_1", message_id: "msg_1", parts: [{ type: "text", text: "hello there" }] }, preview: "hello there", queued_at: new Date(Date.now() - 40_000).toISOString() };
  const sent: string[] = [];
  const app = await open(APP, {
    storage: storage({ "sm.outbox": JSON.stringify([entry]), "laelaps.task.u.th_1": saved }),
    network: hub((r) => {
      sent.push(JSON.parse(r.body ?? "{}").parts[0].text);
      return { status: 202, body: { status: "started" }, delay: keyOf(r) === "idk_1" ? 60_000 : 0 };
    }),
  });
  await app.waitUntil(() => sent.length === 1, { timeout: 15000 });
  await openThread(app);
  await app.waitFor("text:hello there");
  await app.waitFor("label:Waiting to send: hello there", { state: "gone" });
  expect(app.shows("text:Your message hasn't reached Laelaps yet. Check your connection.")).toBe(false);
  expect((await app.storage())["sm.outbox"]).toBe("[]");
  // The next one doesn't wait for that answer either.
  await app.type("id:composer", "and this");
  await app.press("id:send");
  await app.waitUntil(() => sent.length === 2);
  expect(sent).toEqual(["hello there", "and this"]);
});

// Jan 1 (real-model run): a message the hub had queued showed twice for a few seconds, as "Queued"
// and as "Sending… / Discard", until the outbox let go of it. It shows once, as the hub lists it.
test("a message the hub has queued shows once, not also as one still on its way", async () => {
  const now = new Date().toISOString();
  const saved = JSON.stringify({ items: [], states: { thread: { pending_tasks: [{ task_id: "tk_1", preview: "hello there" }] } }, task: "tk_0", lastSeq: 1 });
  const entry = { key: "idk_1", thread_id: "th_1", body: { task_id: "tk_1", message_id: "msg_1", parts: [{ type: "text", text: "hello there" }] }, preview: "hello there", queued_at: now };
  const app = await open(APP, {
    storage: storage({ "sm.outbox": JSON.stringify([entry]), "laelaps.task.u.th_1": saved }),
    network: hub(() => ({ status: 202, body: { status: "pending", position: 1 }, delay: 60_000 })),
  });
  await openThread(app);
  await app.waitFor("label:Queued: hello there");
  expect(app.shows("label:Waiting to send: hello there")).toBe(false);
});
