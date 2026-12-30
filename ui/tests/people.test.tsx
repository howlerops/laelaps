// AUTH-010: letting others in, and what is somebody else's. Against a stub hub: the invite dialog and
// its message, your own name, another person's task and computer, whose name stands beside a message.
import { expect, open, test } from "nsh/test";
import { type Invite, inviteMessage, loginOf } from "../invites";
import { statusLine, threadStatus } from "../status";
import { apply, byLine, empty, lineOf, severalWrote } from "../transcript";

const HUB = "https://hub.test";
const session = (role: string) => JSON.stringify({ token: "t", user: { id: "u", display_name: "Ada" }, org: { id: "o", name: "Lab" }, role });
const machines = [
  { machine_id: "m_1", name: "laptop", kind: "local", presence: { state: "online" }, mine: true, person: "Ada" },
  { machine_id: "m_2", name: "kims-mac", kind: "local", presence: { state: "online" }, mine: false, person: "Kim" },
];
const ask = { interrupt_id: "int_1", kind: "approval", title: "Allow pnpm build", options: [{ option_id: "allow", name: "Allow", kind: "allow_once" }] };
const threads = [
  { thread_id: "th_mine", title: "pricing page", machine_id: "m_1", status: "idle" },
  { thread_id: "th_kim", title: "sorting page", machine_id: "m_2", status: "waiting", pending_interrupts: [ask] },
];
const members = [
  { user_id: "u", display_name: "Ada", role: "admin" },
  { user_id: "u2", display_name: "Kim", role: "admin" },
];
const EXPIRES = Date.UTC(2027, 0, 13, 12);
const invite: Invite = { id: "inv_1", github_login: "octocat", github_id: 583231, role: "admin", expires_at_ms: EXPIRES };

type Req = { method: string; url: string; body?: string | null };
const network = {
  [`GET ${HUB}/v1/machines`]: { body: { machines } },
  [`GET ${HUB}/v1/threads`]: { body: { threads } },
  [`GET ${HUB}/v1/members`]: { body: { members } },
  [`GET ${HUB}/v1/invites`]: { body: { invites: [invite] } },
  [`POST ${HUB}/v1/invites`]: { status: 201, body: { invite } },
  [`DELETE ${HUB}/v1/invites/inv_1`]: { status: 204 },
  [`GET ${HUB}/v1/github/users/octocat`]: { body: { id: 583231, login: "octocat", name: "Mona Lisa" } },
  [`GET ${HUB}/v1/github/users/nobody-here`]: { status: 404, body: { error: { code: "not_found", message: "no" } } },
  [`PATCH ${HUB}/v1/members/me`]: { body: { user_id: "u", display_name: "Ada L" } },
};
const app = (role = "admin", more = {}) => open("../App.tsx", { storage: { "sm.hub": HUB, "sm.session": session(role) }, network: { ...network, ...more }, width: 1440, height: 900 });
const sent = (it: { requests(): unknown }, method: string, end: string) => (it.requests() as Req[]).filter((r) => r.method === method && r.url.endsWith(end));

test("Invite someone: who it is, what they can do, and the message to pass on", async () => {
  const it = await app();
  await it.press("id:settings");
  await it.press("id:settings-members");
  await it.press("id:invite");
  await it.type("id:invite-login", "nobody-here");
  await it.press("id:invite-look");
  await it.waitFor("text:GitHub has no person called nobody-here. Check the spelling.");
  await it.clear("id:invite-login");
  await it.type("id:invite-login", "https://github.com/octocat");
  await it.press("id:invite-look");
  await it.waitFor("text:Mona Lisa");
  await it.waitFor("id:invite-reads");
  // Nobody is invited before Invite is pressed, and "Everything you can" is what it starts on.
  expect(sent(it, "POST", "/v1/invites").length).toBe(0);
  await it.press("id:invite-send");
  await it.waitFor("id:invite-message");
  expect(JSON.parse(sent(it, "POST", "/v1/invites")[0].body ?? "{}")).toEqual({ github_login: "octocat", github_id: 583231, role: "admin" });
  await it.press("id:invite-copy");
  await it.waitFor("text:Copied");
  expect(it.clipboard()).toBe(inviteMessage(invite, HUB));
  await it.press("id:invite-done");
  await it.press("id:invite-revoke-inv_1");
  await it.waitUntil(() => sent(it, "DELETE", "/v1/invites/inv_1").length === 1);
});

test("Members: your own name is yours to change, and only an admin invites", async () => {
  const it = await app("member");
  await it.press("id:settings");
  await it.press("id:settings-members");
  await it.waitFor("id:member-u2");
  await it.waitFor("id:invite", { state: "gone", timeout: 500 });
  expect(sent(it, "GET", "/v1/invites").length).toBe(0);
  await it.press("id:rename-me");
  await it.clear("id:name-input");
  await it.type("id:name-input", "Ada L");
  await it.press("id:name-save");
  await it.waitUntil(() => sent(it, "PATCH", "/v1/members/me").length === 1);
  expect(JSON.parse(sent(it, "PATCH", "/v1/members/me")[0].body ?? "{}")).toEqual({ display_name: "Ada L" });
  await it.waitFor("id:name-dialog", { state: "gone" });
});

test("another person's task is there to read, and says whose it is", async () => {
  const it = await app("admin", { [`GET ${HUB}/v1/threads/th_kim`]: { body: { ...threads[1], events: [] } } });
  await it.press("id:session-th_kim");
  await it.waitFor("id:their-task");
  await it.waitFor("text:This is Kim's task");
  await it.waitFor("id:composer-input", { state: "gone", timeout: 500 });
  await it.waitFor("id:option-allow", { state: "gone", timeout: 500 });
});

test("a task that waits for its own person doesn't ask for you", () => {
  const kims = { ...threads[1], person: "Kim" } as never;
  expect(threadStatus(kims)).toBe("idle");
  expect(statusLine(kims)).toBe("Waiting for Kim");
  expect(threadStatus(threads[1] as never)).toBe("needs_you");
  expect(statusLine({ ...threads[0], status: "running", person: "Kim" } as never)).toBe("Working · Kim");
});

test("names stand beside messages once more than one person wrote", async () => {
  const it = await open("./PeopleAlone.tsx", { width: 900, height: 700 });
  await it.waitFor("text:Sort the list.");
  await it.waitFor("id:by-m1", { state: "gone", timeout: 500 });
  await it.press("id:more");
  await it.waitFor("id:by-m2");
  expect(it.texts().filter((t) => t === "You" || t === "Kim")).toEqual(["You", "Kim"]);
  expect(it.texts().some((t) => t.includes("(You)"))).toBe(true);
});

test("who wrote a message comes from its event, and an agent is no person", () => {
  const t = empty();
  const at = (seq: number, author: unknown) =>
    apply(t, { v: 1, seq, thread_id: "th_1", task_id: null, run_id: null, ts: "2026-12-30T16:00:00Z", event: { type: "UserMessage", message_id: `m${seq}`, author, parts: [{ type: "text", text: "Hi" }] } } as never);
  at(1, { kind: "user", id: "u", name: "Ada" });
  at(2, { kind: "agent", id: "a", name: "helper" });
  expect(severalWrote(t.items, "u")).toBe(false);
  expect(byLine(t.items[0], "u", false)).toBe("");
  at(3, { kind: "user", id: "u2", name: "Kim" });
  expect(severalWrote(t.items, "u")).toBe(true);
  expect(t.items.map((i) => byLine(i, "u", true))).toEqual(["You", "", "Kim"]);
  expect(lineOf(t.items[2], "Kim")).toBe("Kim: Hi");
});

test("a GitHub username is read from what people paste", () => {
  expect(loginOf(" @octocat ")).toBe("octocat");
  expect(loginOf("https://github.com/octocat/")).toBe("octocat");
  for (const bad of ["", "two words", "-x", "a@b.example", "github.com/o/r"]) expect(loginOf(bad)).toBe("");
  const words = inviteMessage(invite, HUB);
  for (const part of [HUB, "octocat", "Continue with GitHub", "January 13"]) expect(words).toContain(part);
});
