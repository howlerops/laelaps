// The hub from the tests (ui/e2e), as the retired web/ tests had it (web/tests/helpers.js): each call
// goes through Bridge.tsx. ui/e2e/run.sh starts the hub and writes env.gen.ts (its address, the
// owner's session, the address the email sign-in lets in, and the turn-event examples).
import { open } from "nsh/test";
import { env } from "./env.gen";

export const base = env.base;
/** What `run.sh` ran the tests on: "headless", or the `--target` given ("web", "tui", ...). */
export const target: string = env.target;
/** The window for tests that open a task from the home. A terminal presses where a row is drawn, and
 * the home lists every test file's tasks, so there the window is tall enough to draw them all. */
export const tall = target === "tui" ? { width: 390, height: 2400 } : {};
export const ownerToken = env.ownerToken;

let counter = 0;
export const unique = (prefix: string) => `${prefix}-${Date.now().toString(36)}-${(counter++).toString(36)}`;

export type Reply = { status: number; body: any; location?: string | null };

/** `{status, body}` of one API call. */
export async function api(
  method: string,
  path: string,
  options: { token?: string; body?: unknown; key?: string; redirect?: "manual" } = {},
): Promise<Reply> {
  const headers: Record<string, string> = {};
  if (options.token) headers.authorization = `Bearer ${options.token}`;
  if (options.key) headers["idempotency-key"] = options.key;
  if (options.body !== undefined) headers["content-type"] = "application/json";
  const bridge = await open("./Bridge.tsx", {
    storage: { req: JSON.stringify({ method, url: `${base}${path}`, headers, body: options.body, redirect: options.redirect }) },
    network: "live",
  });
  await bridge.waitFor("text:/^res:/", { timeout: 20000 });
  const line = (await bridge.texts()).find((t: string) => t.startsWith("res:"))!;
  return JSON.parse(line.slice(4));
}

async function ok(call: Promise<Reply>, status: number): Promise<any> {
  const reply = await call;
  if (reply.status !== status) throw new Error(`${status} expected, got ${reply.status}: ${JSON.stringify(reply.body)}`);
  return reply.body;
}

export const owner = (method: string, path: string, body?: unknown) =>
  api(method, path, { token: ownerToken, body, key: unique("idk") });

/** A machine paired through the device flow and approved by the owner. */
export async function pairMachine(name = unique("laptop")): Promise<{ machine_id: string; credential: string; name: string }> {
  let start: Reply = { status: 0, body: null };
  for (let attempt = 0; attempt < 12; attempt += 1) {
    start = await api("POST", "/v1/devices/code", { body: {} });
    if (start.status !== 429) break;
    await new Promise((resolve) => setTimeout(resolve, 5000));
  }
  const code = await ok(Promise.resolve(start), 200);
  await ok(api("POST", "/v1/devices/approve", { token: ownerToken, body: { user_code: code.user_code, name } }), 200);
  const granted = await ok(api("POST", "/v1/devices/token", { body: { device_code: code.device_code } }), 200);
  return { machine_id: granted.machine_id, credential: granted.credential, name };
}

/** One online machine shared by a test file's tests (pairing is rate limited per address). */
let shared: Promise<{ machine_id: string; credential: string; name: string }> | null = null;
export function machine() {
  shared ??= pairMachine(unique("desk")).then(async (m) => {
    await setPresence(m.machine_id, "online");
    return m;
  });
  return shared;
}

/** The email sign-in's link for `email`, or null when the hub mailed none (an address it does not
 * allow). The local hub has dev fixtures on, so its answer carries the link it mailed. */
export async function signinLink(email: string = env.signinEmail): Promise<string | null> {
  const started = await ok(api("POST", "/v1/auth/email/start", { body: { email } }), 202);
  return typeof started.link === "string" ? started.link : null;
}

/** A fresh sign-in token for the owner (the allowed address). */
export async function signinToken(): Promise<string> {
  const link = await signinLink();
  if (!link) throw new Error("the hub made no sign-in link for the allowed address");
  return new URL(link).hash.replace(/^#token=/, "");
}

/** A session for the owner's user, as the app stores it after the email sign-in. */
export async function session(): Promise<any> {
  return ok(api("POST", "/v1/auth/email/redeem", { body: { token: await signinToken() } }), 201);
}

export const setPresence = (machineId: string, state: string) =>
  ok(owner("POST", `/v1/dev/fixtures/machines/${machineId}/presence`, { state }), 200);

export const addThread = (machineId: string, title: string, status = "idle", threadId = unique("th"), init = false) =>
  ok(owner("POST", "/v1/dev/fixtures/threads", { machine_id: machineId, title, status, thread_id: threadId, init }), 200);

/** A thread hosted in the owner's org (a real Thread DO), ready for events. */
export const addHostedThread = (machineId: string, title = "Transcript fixture") =>
  addThread(machineId, title, "idle", unique("th"), true);

/** Appends one envelope; the hub stamps `seq`. */
export const appendEvent = (threadId: string, envelope: any) =>
  ok(owner("POST", `/v1/dev/threads/${threadId}/events`, { ...envelope, thread_id: threadId, seq: 0 }), 200);

export const sendPrompt = (threadId: string, text: string) =>
  ok(
    api("POST", `/v1/threads/${threadId}/prompts`, {
      token: ownerToken,
      body: { task_id: unique("tk"), parts: [{ type: "text", text }] },
      key: unique("idk"),
    }),
    202,
  );

/** A turn-event example (crates/protocol/schemas/turn-event/examples) with fields replaced. */
export function example(name: string, patch: Record<string, unknown> = {}): any {
  return { ...JSON.parse(JSON.stringify(env.examples[name])), ...patch };
}

export function interruptEvent(task: string, id: string, title = "Allow edit to src/main.rs?") {
  const base = example("Interrupt", { task_id: task, run_id: "run_a" });
  return { ...base, event: { ...base.event, interrupt_id: id, title, expires_at: new Date(Date.now() + 600_000).toISOString() } };
}

/** Storage for the app: this hub, and (when given) a session. */
export function storage(signedIn?: any): Record<string, string> {
  const values: Record<string, string> = { "sm.hub": base };
  if (signedIn) values["sm.session"] = JSON.stringify(signedIn);
  return values;
}

type App = Awaited<ReturnType<typeof open>>;

/** Opens the account menu (the sidebar's footer on wide screens, the avatar on phones) and picks an
 * item: `members`, `notifications` (Settings) or `signout`. */
export async function fromAccountMenu(app: App, item: "members" | "notifications" | "signout"): Promise<void> {
  // An admin with no computer and no task of their own is asked to set one up first (Setup.tsx).
  // The app may stand there for a moment before it knows, so the menu is opened again after it.
  for (let i = 0; i < 2; i++) {
    await app.waitUntil(() => app.shows("id:account") || app.shows("id:setup-skip"), { timeout: 15000 });
    if (app.shows("id:setup-skip")) await app.press("id:setup-skip");
    await app.waitFor("id:account", { timeout: 15000 });
    await app.press("id:account");
    await app.waitUntil(() => app.shows(`id:${item}`) || app.shows("id:setup-skip"), { timeout: 15000 });
    if (app.shows(`id:${item}`)) break;
  }
  await app.waitFor(`id:${item}`, { timeout: 15000 });
  await app.press(`id:${item}`);
}

/** One request to the computer of rc.test.tsx (ui/e2e/rcctl.mjs, which run.sh starts). */
export async function computer(path: string, body: unknown = {}, timeout = 30000): Promise<any> {
  const bridge = await open("./Bridge.tsx", {
    storage: { req: JSON.stringify({ method: "POST", url: `${env.rc}${path}`, headers: { "content-type": "application/json" }, body }) },
    network: "live",
  });
  await bridge.waitFor("text:/^res:/", { timeout });
  const line = (await bridge.texts()).find((t: string) => t.startsWith("res:"))!;
  const reply = JSON.parse(line.slice(4));
  if (reply.status !== 200) throw new Error(`rcctl ${path} answered ${reply.status}: ${JSON.stringify(reply.body)}`);
  if (reply.body?.error) throw new Error(`rc-runner: ${reply.body.error}`);
  return reply.body;
}

/** The labels a screen reader reads, in screen order (the transcript's rows say "You: …" and
 * "Agent: …"; their text is drawn without the prefix). */
export async function spoken(app: { accessibility: (selector?: string) => unknown }): Promise<string[]> {
  const out: string[] = [];
  const walk = (node: any) => {
    if (!node) return;
    if (typeof node.label === "string" && node.label) out.push(node.label);
    for (const child of node.children ?? []) walk(child);
  };
  walk(await app.accessibility());
  return out;
}
