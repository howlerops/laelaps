// M7-009b9 (was web/tests/rc.spec.js, M2B-019): start on the computer, continue from the phone,
// survive a dropped tunnel, with the nsh app as the phone against a real local hub.
//
// The computer is `cli e2e rc-runner` (crates/cli/src/e2e/rc.rs): the interactive `sm --rc`
// session (TUI session, bridge, acp-mock, the runner's tunnel client) paired with the hub as a real
// machine. Its tunnel goes through a TCP proxy that the test cuts and restores. ui/e2e/rcctl.mjs
// runs it and passes the test's lines to it (`computer()` in hubapi.ts). The same steps and
// strings as `cargo run -p cli -- e2e rc`, where a headless client-core is the phone.
//
// The photo is picked in the app where nsh answers the system's picker (headless); on the other
// targets (`--target tui|web`) rcctl uploads the same bytes and sends the same prompt as the app
// would, and every other step still goes through the app.
import { expect, open, test } from "nsh/test";
import { computer, owner, pairMachine, session, spoken, storage, tall, target, unique } from "./hubapi";

const APP = "../App.tsx";

const USER = [
  "start on the computer",
  "look at this photo from the phone",
  "typed on the terminal while the phone approves",
  "phone message before the tunnel drops",
  "typed on the terminal while the tunnel is down",
];
const AGENT = [
  "Computer reply: terminal prompt received.",
  "Phone reply: image received.",
  "Phone reply: approval applied.",
  "Computer reply: typed during approval.",
  "Cut reply: before the drop.",
  "Cut reply: after the drop.",
  "Computer reply: typed while offline.",
];
const PNG = new Uint8Array([
  0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52, 0x00, 0x00, 0x00,
  0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f, 0x15, 0xc4, 0x89,
]);
const PNG_BASE64 = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJ";

const escape = (text: string) => text.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));

async function until<T>(what: string, read: () => Promise<T>, ok: (value: T) => boolean, timeout = 30000): Promise<T> {
  const end = Date.now() + timeout;
  for (;;) {
    const value = await read();
    if (ok(value)) return value;
    if (Date.now() > end) throw new Error(`${what}: still ${JSON.stringify(value)}`);
    await sleep(500);
  }
}

async function presence(machineId: string): Promise<string | undefined> {
  const reply = await owner("GET", "/v1/machines");
  return reply.body?.machines?.find((m: any) => m.machine_id === machineId)?.presence?.state;
}

/** The open approval of the thread (the hub's thread list), once there is exactly one. */
async function openApproval(thread: string): Promise<string> {
  const pending = await until(
    "the open approvals",
    async () => {
      const reply = await owner("GET", "/v1/threads");
      const row = (reply.body?.threads ?? []).find((t: any) => t.thread_id === thread);
      return (row?.pending_interrupts ?? []) as any[];
    },
    (list) => list.length === 1,
  );
  return pending[0].interrupt_id;
}

const type = (text: string) => computer("/ask", { line: `type ${text}` });
const lines = (texts: string[], prefix: string) => texts.filter((t) => t.startsWith(prefix)).map((t) => t.slice(prefix.length));

test(
  "rc: computer to phone and back, across a dropped tunnel",
  async () => {
    const title = unique("rc-app");
    const machine = await pairMachine(unique("desk"));
    const { thread_id: thread } = await computer(
      "/start",
      { machine_id: machine.machine_id, credential: machine.credential, title },
      150000,
    );
    const signedIn = await session();

    // 1. The terminal types; the phone finds the session the computer started and sees it.
    await type(USER[0]);
    const app = await open(APP, { storage: storage(signedIn), network: "live", ...tall });
      await app.waitFor(`id:session-${thread}`, { timeout: 15000 });
    await app.press(`id:session-${thread}`);
    await app.waitFor("label:Live", { timeout: 15000 });
    await app.waitFor(`label:You: ${USER[0]}`, { timeout: 15000 });
    await app.waitFor(`text:/${escape(AGENT[0])}/`, { timeout: 15000 });

    // 2. A message with a photo goes from the phone; the approval is answered while the computer
    // types. The terminal's line waits behind the turn and runs after it.
    const picking = target === "headless" && app.shows("id:photo");
    if (picking) {
      app.onPick(() => [{ name: "photo.png", type: "image/png", data: PNG }]);
      await app.press("id:photo");
      await app.waitFor("label:photo.png: Ready", { timeout: 15000 });
      await app.type("id:composer", USER[1]);
      await app.press("id:send");
    } else {
      const sent = await computer("/photo", { token: signedIn.token, thread, text: USER[1] });
      expect(sent.status).toBe(202);
    }
    await app.waitFor(`label:You: ${USER[1]} [photo.png]`, { timeout: 15000 });
    const first = await openApproval(thread);
    await app.waitFor(`id:answer-${first}-allow`, { timeout: 15000 });
    await Promise.all([type(USER[2]), app.press(`id:answer-${first}-allow`)]);
    await app.waitFor(`text:/${escape(AGENT[2])}/`, { timeout: 30000 });
    await app.waitFor(`text:/${escape(AGENT[3])}/`, { timeout: 30000 });
    await app.waitFor(`label:You: ${USER[2]}`, { timeout: 15000 });

    // The agent got the image bytes with the phone's text.
    const prompts = (await computer("/ask", { line: "prompts" })).value;
    expect(prompts.length).toBe(3);
    expect(prompts[1]).toContainEqual({ type: "text", text: USER[1] });
    expect(prompts[1]).toContainEqual({ type: "image", mimeType: "image/png", data: PNG_BASE64 });

    // 3. The tunnel is cut mid-turn and restored: nothing is lost or repeated.
    await app.type("id:composer", USER[3]);
    await app.press("id:send");
    const second = await openApproval(thread);
    await app.waitFor(`id:answer-${second}-allow`, { timeout: 15000 });
    await app.waitFor(`text:/${escape(AGENT[4])}/`, { timeout: 15000 });

    await computer("/ask", { line: "cut" });
    await until("the machine's presence after the cut", () => presence(machine.machine_id), (s) => s !== "online");
    await type(USER[4]);
    await app.press(`id:answer-${second}-allow`);
    await app.waitFor(`id:answer-${second}-allow`, { state: "gone", timeout: 15000 });
    // The answer is with the hub and the agent is behind the dropped tunnel: the turn does not move.
    await sleep(2500);
    expect((await app.texts()).some((t) => t.includes(AGENT[5]))).toBe(false);

    await computer("/ask", { line: "restore" });
    await until("the machine's presence after the restore", () => presence(machine.machine_id), (s) => s === "online");
    await app.waitFor(`text:/${escape(AGENT[5])}/`, { timeout: 30000 });
    await app.waitFor(`text:/${escape(AGENT[6])}/`, { timeout: 30000 });
    await app.waitFor(`label:You: ${USER[4]}`, { timeout: 15000 });

    // 4. No gap and no repeat: in the app, in the hub's log and in the terminal's own log.
    // What a screen reader reads, in order: each message row says "You: …" or "Agent: …".
    const shown = await spoken(app);
    expect(lines(shown, "You: ")).toEqual([USER[0], `${USER[1]} [photo.png]`, ...USER.slice(2)]);
    const agentShown = lines(shown, "Agent: ").join(" ");
    let at = -1;
    for (const reply of AGENT) {
      const next = agentShown.indexOf(reply, at + 1);
      expect(next > at).toBe(true);
      expect(agentShown.indexOf(reply, next + 1)).toBe(-1);
      at = next;
    }

    const { events: log } = await computer("/log", { token: signedIn.token, thread });
    expect(log.map((e: any) => e.seq)).toEqual(log.map((_: unknown, index: number) => index + 1));
    const events = (kind: string) => log.filter((e: any) => e.event.type === kind);
    expect(events("UserMessage").map((e: any) => e.event.parts.find((p: any) => p.type === "text").text)).toEqual(USER);
    expect(new Set(events("UserMessage").map((e: any) => e.event.message_id)).size).toBe(USER.length);
    expect(events("TextMessageContent").map((e: any) => e.event.delta)).toEqual(AGENT);
    expect(events("Interrupt").length).toBe(2);
    expect(events("InterruptResolved").length).toBe(2);
    expect(new Set(events("InterruptResolved").map((e: any) => e.event.interrupt_id)).size).toBe(2);
    expect(events("RunError").length).toBe(0);
    expect(events("RunFinished").filter((e: any) => e.event.outcome.type === "success").length).toBe(5);

    const seen = (await computer("/ask", { line: "seen" })).value;
    const own = (kind: string) => seen.filter((e: any) => e.event.type === kind);
    expect(own("UserMessage").map((e: any) => e.event.message_id).sort()).toEqual(
      events("UserMessage").map((e: any) => e.event.message_id).sort(),
    );
    expect(own("TextMessageContent").map((e: any) => e.event.delta)).toEqual(AGENT);
    expect((await computer("/ask", { line: "prompts" })).value.length).toBe(USER.length);
  },
  300000,
);
