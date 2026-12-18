// The composer's outbox (ui/outbox.ts) against a stub hub: a message survives a failed send and
// a restart, every retry carries the same Idempotency-Key, and a refused one stays to discard.
import { expect, open, test } from "nsh/test";

const APP = "../App.tsx";
const HUB = "https://hub.test";
const SESSION = JSON.stringify({ token: "t", user: { id: "u", display_name: "Ada" }, org: { id: "o", name: "Lab" }, role: "owner" });
const thread = { thread_id: "th_1", title: "Fix login", machine_id: "m_1", status: "idle" };

type Req = { method: string; url: string; headers: Record<string, string>; body?: string | null };

function hub(prompts: (request: Req) => { status?: number; body?: unknown; error?: string }) {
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
  await app.press("id:tab-sessions");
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
  await app.waitFor("text:Waiting to send. It goes as soon as the hub is reachable.");
  await app.waitFor("text:Waiting to send: hello there");
  online = true;
  await app.waitFor("text:Waiting to send: hello there", { state: "gone", timeout: 15000 });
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
  await first.waitFor("text:Waiting to send: after restart");
  const kept = (await first.storage())["sm.outbox"];
  const [entry] = JSON.parse(kept);
  expect(entry.preview).toBe("after restart");

  const second = await open(APP, { storage: storage({ "sm.outbox": kept }), network: hub(() => ({ status: 202, body: { status: "accepted" } })) });
  await second.waitFor("text:Ada · Lab");
  await openThread(second);
  await second.waitFor("text:Waiting to send: after restart", { state: "gone", timeout: 15000 });
  const sent = promptCalls((await second.requests()) as Req[]);
  expect(sent.length).toBe(1);
  expect(keyOf(sent[0])).toBe(entry.key);
});

test("a message the hub refuses stays marked until it is discarded", async () => {
  const app = await open(APP, { storage: storage(), network: hub(() => ({ status: 422, body: { error: "invalid_parts" } })) });
  await openThread(app);
  await app.type("id:composer", "bad one");
  await app.press("id:send");
  await app.waitFor("text:The hub refused it (422).");
  await app.waitFor("text:Not sent (422 invalid_parts): bad one");
  const [entry] = JSON.parse((await app.storage())["sm.outbox"]);
  await app.press(`id:discard-${entry.key}`);
  await app.waitFor("text:Not sent (422 invalid_parts): bad one", { state: "gone" });
  expect((await app.storage())["sm.outbox"]).toBe("[]");
  expect(promptCalls((await app.requests()) as Req[]).length).toBe(1);
});

test("signing out forgets the waiting messages", async () => {
  const app = await open(APP, { storage: storage(), network: { ...hub(() => ({ error: "offline" })), [`DELETE ${HUB}/v1/auth/sessions/current`]: { status: 204 } } });
  await openThread(app);
  await app.type("id:composer", "never mind");
  await app.press("id:send");
  await app.waitFor("text:Waiting to send: never mind");
  await app.press("id:back");
  await app.press("id:signout");
  await app.waitFor("text:Sign in with a device code");
  expect((await app.storage())["sm.outbox"]).toBe("[]");
});
