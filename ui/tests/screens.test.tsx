// Phase 2 screens (docs/ux/standard.md §5–§7) against a stub hub: a machine's page, Approve a
// computer (OtpInput, the origin panel, the link's code only shown), Members (role Select, Remove
// behind a confirm dialog, no invites), Settings (Members entry, the workspace image row), the keyboard (sidebar arrows, the
// next "needs you" shortcut, the palette's shortcut) and the transcript's diff.
import { expect, open, test } from "nsh/test";
import { blocks, choiceOf, diffLines, failureOf, footerOf, type Item, stepsLine } from "../transcript";

const HUB = "https://hub.test";
const SESSION = JSON.stringify({ token: "t", user: { id: "u", display_name: "Ada" }, org: { id: "o", name: "Lab" }, role: "owner" });
const option = (id: string, name: string, kind: string) => ({ option_id: id, name, kind });
const interrupt = (id: string, title: string) => ({ interrupt_id: id, kind: "approval", title, options: [option("allow", "Allow", "allow_once"), option("reject", "Deny", "reject_once")] });
const machines = [
  { machine_id: "m_1", name: "laptop", presence: { state: "online" }, capabilities: { harnesses: ["claude"] } },
  { machine_id: "m_2", name: "build-box", presence: { state: "offline" } },
];
const threads = [
  { thread_id: "th_a", title: "pricing page", machine_id: "m_1", status: "waiting", pending_interrupts: [interrupt("int_1", "Allow pnpm db:migrate")] },
  { thread_id: "th_b", title: "docs", machine_id: "m_1", status: "waiting", pending_interrupts: [interrupt("int_2", "Allow rm -rf dist")] },
  { thread_id: "th_run", title: "website", machine_id: "m_1", status: "running" },
  { thread_id: "th_idle", title: "core", machine_id: "m_2", status: "idle" },
];
const members = [
  { user_id: "u", display_name: "Ada", role: "owner" },
  { user_id: "u2", display_name: "Sam", role: "member" },
];
const pending = { user_code: "ABCD-EFGH", requested_at: new Date().toISOString(), expires_at: new Date(Date.now() + 600_000).toISOString(), ip: "203.0.113.7", country: "NL" };

type Req = { method: string; url: string; body?: string | null };
const network = {
  [`GET ${HUB}/v1/machines`]: { body: { machines } },
  [`GET ${HUB}/v1/threads`]: { body: { threads } },
  [`GET ${HUB}/v1/members`]: { body: { members } },
  [`PATCH ${HUB}/v1/members/u2`]: { body: { user_id: "u2", role: "viewer" } },
  [`DELETE ${HUB}/v1/members/u2`]: { status: 204 },
  [`POST ${HUB}/v1/devices/lookup`]: { body: pending },
  [`POST ${HUB}/v1/devices/approve`]: { status: 204 },
};
const storage = { "sm.hub": HUB, "sm.session": SESSION };
const wide = { storage, network, width: 1440, height: 900 };

test("a machine's page: its presence, its sessions and Add a computer", async () => {
  const app = await open("../App.tsx", wide);
  await app.press("id:machine-open-m_1");
  await app.waitFor("id:machine-page-m_1");
  await app.waitFor("id:machine-session-th_a");
  await app.waitFor("id:machine-session-th_run");
  await app.waitFor("id:machine-session-th_idle", { state: "gone", timeout: 500 });
  expect(app.accessibility("id:machine-presence-m_1")?.label).toBe("Online");
  await app.press("id:machine-add-device");
  await app.waitFor("id:device-dialog");
  // The page it was opened from is still behind it, and there after it.
  await app.waitFor("id:machine-page-m_1");
  await app.keyboard.press("escape");
  await app.waitFor("id:device-dialog", { state: "gone" });
  await app.waitFor("id:machine-page-m_1");
});

test("Add a computer: the commands to run are whole, before the code and after Approve", async () => {
  const app = await open("../App.tsx", wide);
  await app.press("id:device");
  await app.waitFor(`text:laelaps login --hub ${HUB}`);
  await app.press("id:device-login-copy");
  await app.waitFor("text:Copied");
  expect(app.clipboard()).toBe(`laelaps login --hub ${HUB}`);
  await app.waitFor("id:device-install", { state: "gone", timeout: 500 });
  await app.press("id:device-get");
  await app.waitFor("id:device-install");
  await app.type("id:device-code", "abcd-efgh");
  await app.press("id:device-check");
  await app.type("id:device-name", "My Mac");
  await app.press("id:device-approve");
  await app.waitFor("text:Approved. Two steps are left on My Mac: answer y to join, then run this and leave it open:");
  expect(app.texts()).toContain("laelaps rc");
});

test("Add a computer: the code is typed, looked up, and its origin shown before Approve", async () => {
  const app = await open("../App.tsx", wide);
  await app.press("id:device");
  await app.waitFor("id:device-dialog");
  await app.waitFor("id:device-approve", { state: "gone", timeout: 500 });
  await app.type("id:device-code", "abcd-efgh");
  await app.press("id:device-check");
  await app.waitFor("id:device-origin");
  const texts = app.texts();
  for (const t of ["ABCD-EFGH", "NL", "203.0.113.7"]) expect(texts).toContain(t);
  const lookup = (app.requests() as Req[]).find((r) => r.url.endsWith("/v1/devices/lookup"));
  expect(JSON.parse(lookup?.body ?? "{}")).toEqual({ user_code: "ABCD-EFGH" });
  await app.waitFor("id:device-approve");
});

test("a phone shows Add a computer as a sheet", async () => {
  const app = await open("../App.tsx", { storage, network, width: 390, height: 844 });
  await app.press("id:computer-open");
  await app.press("id:computer-add");
  await app.waitFor("id:device-form");
  expect(app.shows("id:device-dialog")).toBe(false);
});

test("Members: the role is a Select, Remove asks in a dialog, and there is no invite", async () => {
  const app = await open("../App.tsx", wide);
  await app.press("id:settings");
  await app.press("id:settings-members");
  await app.waitFor("id:member-u2");
  expect(app.texts().some((t) => /invite/i.test(t))).toBe(false);
  // Your own row has no controls.
  await app.waitFor("id:member-more-u", { state: "gone", timeout: 500 });
  await app.press("id:role-u2");
  // A terminal draws the Select's rows itself, by their titles.
  await app.press(app.shows("id:role-u2-viewer") ? "id:role-u2-viewer" : "text:Viewer");
  await app.waitUntil(() => (app.requests() as Req[]).some((r) => r.method === "PATCH"));
  const patch = (app.requests() as Req[]).find((r) => r.method === "PATCH");
  expect(JSON.parse(patch?.body ?? "{}")).toEqual({ role: "viewer" });
  await app.press("id:member-more-u2");
  await app.press("id:remove-u2");
  await app.waitFor("text:Remove Sam?");
  expect((app.requests() as Req[]).some((r) => r.method === "DELETE")).toBe(false);
  await app.press("id:confirm-remove-u2");
  await app.waitUntil(() => (app.requests() as Req[]).some((r) => r.method === "DELETE" && r.url.endsWith("/v1/members/u2")));
});

// M4-001e: owners and admins see the default workspace image, and can make a newer one CI
// registered the default; members see no such row.
const images = {
  versions: [
    { tag: "2026.12.24-a111ccaea438", digest: `sha256:${"1".repeat(64)}`, created_at: "2026-12-24T15:40:00Z", is_default: false },
    { tag: "2026.12.24-b74a8e1330c3", digest: `sha256:${"2".repeat(64)}`, created_at: "2026-12-24T02:20:00Z", is_default: true },
  ],
  default: "2026.12.24-b74a8e1330c3",
};
test("Settings: the workspace image row makes the newest version the default", async () => {
  const app = await open("../App.tsx", {
    ...wide,
    network: {
      ...network,
      [`GET ${HUB}/v1/images`]: { body: images },
      [`POST ${HUB}/v1/images/2026.12.24-a111ccaea438/default`]: { body: { version: { ...images.versions[0], is_default: true } } },
    },
  });
  await app.press("id:settings");
  await app.waitFor("text:Default: 2026.12.24-b74a8e1330c3");
  await app.waitFor("text:Newest: 2026.12.24-a111ccaea438. It can start once its deploy has run, a few minutes after it is built.");
  await app.press("id:settings-image-default");
  await app.waitUntil(() => (app.requests() as Req[]).some((r) => r.method === "POST" && r.url.endsWith("/v1/images/2026.12.24-a111ccaea438/default")));
  await app.waitFor("text:Default: 2026.12.24-a111ccaea438");
  await app.waitFor("text:New workspaces now start 2026.12.24-a111ccaea438. Running ones keep theirs.");
  expect(app.shows("id:settings-image-default")).toBe(false);
});

test("Settings: no image button when the newest is the default, and no row for a member", async () => {
  const current = { versions: [images.versions[1]], default: images.default };
  const owner = await open("../App.tsx", { ...wide, network: { ...network, [`GET ${HUB}/v1/images`]: { body: current } } });
  await owner.press("id:settings");
  await owner.waitFor("text:Default: 2026.12.24-b74a8e1330c3");
  expect(owner.shows("id:settings-image-default")).toBe(false);
  const member = JSON.stringify({ token: "t", user: { id: "u2", display_name: "Sam" }, org: { id: "o", name: "Lab" }, role: "member" });
  const app = await open("../App.tsx", { ...wide, storage: { ...storage, "sm.session": member }, network: { ...network, [`GET ${HUB}/v1/images`]: { body: images } } });
  await app.press("id:settings");
  await app.waitFor("id:settings-members");
  expect(app.shows("id:settings-image")).toBe(false);
});

test("the sidebar's rows take Up and Down, and Return opens one", async () => {
  const app = await open("../App.tsx", { ...wide, platform: "web" });
  await app.waitFor("id:needs-th_a");
  // Tab past the palette button, the sidebar toggle and New task to the first row, then walk with the arrows.
  for (let i = 0; i < 4; i += 1) await app.keyboard.press("tab");
  await app.keyboard.press("down");
  await app.keyboard.press("enter");
  await app.waitUntil(() => app.accessibility("id:needs-th_b")?.selected === true);
  expect(app.accessibility("id:needs-th_a")?.selected).toBe(false);
});

test("Cmd or Ctrl+J goes to the next session that needs you, and wraps", async () => {
  const app = await open("../App.tsx", wide);
  await app.waitFor("id:needs-th_a");
  const open_ = (id: string) => app.waitUntil(() => app.accessibility(`id:needs-${id}`)?.selected === true);
  await app.keyboard.press("mod+j");
  await open_("th_a");
  await app.waitFor("id:standing");
  await app.keyboard.press("mod+j");
  await open_("th_b");
  await app.keyboard.press("mod+j");
  await open_("th_a");
  await app.keyboard.press("mod+shift+j");
  await open_("th_b");
});

test("the palette opens with Cmd/Ctrl+K and names its shortcut on the sidebar", async () => {
  const app = await open("../App.tsx", wide);
  await app.waitFor("id:palette-open");
  // "⌘K" on a Mac (in a browser too), "⌃K" in a Mac terminal, "Ctrl+K" elsewhere.
  expect(app.texts().some((t) => ["⌘K", "⌃K", "Ctrl+K"].includes(t))).toBe(true);
  await app.keyboard.press("mod+k");
  await app.waitFor("id:palette");
  await app.waitFor("text:Next waiting for you");
  await app.waitFor("text:laptop");
});

test("a diff keeps three lines around each change, removed lines before added ones", () => {
  const old = ["a", "b", "c", "d", "e", "f", "g", "h", "i"].join("\n");
  const next = ["a", "b", "c", "d", "E", "f", "g", "h", "i"].join("\n");
  const lines = diffLines(old, next);
  expect(lines.map((l) => `${l.op}${l.text}`)).toEqual([" b", " c", " d", "-e", "+E", " f", " g", " h"]);
  expect(diffLines(null, "x\ny").every((l) => l.op === "+")).toBe(true);
});

test("a run's footer says how long it worked", () => {
  const base = { id: "run:r", kind: "run", key: "r", seq: 1 };
  expect(footerOf({ ...base, status: "finished", startedAt: "2026-01-01T00:00:00Z", endedAt: "2026-01-01T00:01:25Z" })).toBe("Worked for 1m 25s");
  expect(footerOf({ ...base, status: "finished", startedAt: "2026-01-01T00:00:00Z", endedAt: "2026-01-01T00:00:12Z" })).toBe("Worked for 12s");
  expect(footerOf({ ...base, status: "interrupted" })).toBe("Paused · waiting for you");
  expect(footerOf({ ...base, status: "finished" })).toBe("Done");
});

// ---- the conversation as it is drawn ----
const step = (key: string, toolKind: string, fields: Partial<Item> = {}): Item => ({ id: `tool:${key}`, kind: "tool", key, seq: 1, status: "completed", toolKind, ...fields });
const said = (key: string, text: string): Item => ({ id: `text:${key}`, kind: "text", key, seq: 1, text });
const you = (key: string, text: string): Item => ({ id: `user:${key}`, kind: "user", key, seq: 1, text });

test("steps between words fold into one block, and a turn's changed files come after its answer", () => {
  const edit = step("t3", "edit", { diffs: [{ path: "a.js", oldText: "one\ntwo\n", newText: "one\nthree\nfour\n" }] });
  const items = [you("u1", "Fix it"), said("a1", "Looking."), step("t1", "execute", { status: "failed", args: { command: "npm test" } }), step("t2", "read"), edit, said("a2", "Fixed."), you("u2", "Thanks")];
  const drawn = blocks(items, false);
  expect(drawn.map((b) => (b.kind === "item" ? b.item.kind : b.kind))).toEqual(["user", "text", "steps", "text", "changed", "user"]);
  const steps = drawn[2];
  expect(steps.kind === "steps" ? stepsLine(steps.items) : "").toBe("3 steps: 1 command, 1 file read, 1 change, 1 failed");
  const changed = drawn[4];
  expect(changed.kind === "changed" ? changed.files.map((f) => [f.path, f.added, f.removed]) : []).toEqual([["a.js", 2, 1]]);
});

test("the step going on now, and an open question, are not in the conversation: they have their own places", () => {
  const open_: Item = { id: "interrupt:i", kind: "interrupt", key: "i", seq: 1, title: "npm install", outcome: null };
  const items = [you("u1", "Go"), step("t1", "read"), open_, step("t2", "execute", { status: "in_progress", args: { command: "npm test" } })];
  const kinds = (live: boolean) => blocks(items, live).map((b) => (b.kind === "steps" ? `steps ${b.items.length}` : b.kind === "item" ? b.item.kind : b.kind));
  expect(kinds(true)).toEqual(["user", "steps 1"]);
  expect(kinds(false)).toEqual(["user", "steps 2"]);
});

test("answers read as whole sentences, and an agent's own longer words are kept", () => {
  const options = [option("a", "Allow", "allow_once"), option("b", "Always Allow", "allow_always"), option("c", "Reject", "reject_once")];
  expect(options.map((o) => choiceOf(o, options))).toEqual(["Yes, this once", "Yes, and don't ask again", "No"]);
  const own = [option("a", "Yes, and don't ask again for npm install", "allow_always"), option("b", "Postgres", "allow_once"), option("c", "SQLite", "allow_once")];
  expect(own.map((o) => choiceOf(o, own))).toEqual(["Yes, and don't ask again for npm install", "Postgres", "SQLite"]);
});

test("a failure says what happened in plain words", () => {
  expect(failureOf({ message: "authentication_error: OAuth token has expired (401)" }, "Claude Code")).toMatchObject({ title: "Claude Code isn't signed in any more", signin: true });
  // What Teumi 0.1.21 prints when it has no sign-in at all, alone and as Laelaps passes it on.
  for (const message of ["error: cannot start: anthropic: request failed", "could not start the agent: cannot start: anthropic: request failed"])
    expect(failureOf({ message }, "Teumi")).toMatchObject({ title: "Teumi isn't signed in", signin: true });
  // It never began, and nobody said why.
  for (const message of ["could not start the agent: the connection closed", "the agent did not start within 60 seconds; check its sign-in and network, then try again", "the agent's session ended before it read this: it stopped"])
    expect(failureOf({ message }, "Teumi")).toMatchObject({ title: "Teumi didn't start", signin: false, start: true });
  expect(failureOf({ message: "429 rate limit" }, "Teumi").title).toBe("The plan's limit is used up for now");
  expect(failureOf({ message: "budget exceeded: assembled context is over 180000 tokens" }, "Teumi").title).toBe("This conversation is too long to go on");
  expect(failureOf({ message: "Your credit balance is too low to access the Anthropic API." }, "Teumi").title).toBe("The plan has no usage left");
  expect(failureOf({ message: "You are out of extra usage." }, "Teumi").title).toBe("The plan has no usage left");
  expect(failureOf({ message: "permission_error: Your organization has disabled Claude subscription access. (403)" }, "Teumi")).toMatchObject({ title: "Teumi's account isn't allowed to do this", signin: false });
  expect(failureOf({ message: "403 OAuth token has been revoked." }, "Teumi").signin).toBe(true);
  expect(failureOf({ message: "not signed in: run `/auth` → Anthropic or set ANTHROPIC_API_KEY" }, "Teumi")).toMatchObject({ title: "Teumi isn't signed in", signin: true });
  expect(failureOf({ message: "This would exceed the rate limit of 30,000 input tokens per minute (429)" }, "Teumi").title).toBe("The plan's limit is used up for now");
  expect(failureOf({ message: "boom" }, "Teumi")).toMatchObject({ title: "It stopped with an error", signin: false });
});

test("a change to AGENTS.md is asked in its own words, and a withdrawn question leaves a line", async () => {
  const { detailOf } = await import("../screens/Approval");
  const { apply, empty } = await import("../transcript");
  const tool = { kind: "tool", key: "call_md", toolKind: "edit", paths: ["/workspace/repo/AGENTS.md"] } as unknown as Item;
  const ask = detailOf({ kind: "interrupt", key: "int_1", interruptKind: "approval" } as unknown as Item, tool, "");
  expect(ask.ask).toBe("Let the agent change AGENTS.md?");
  expect(ask.risk).toContain("no answer in 10 minutes is a no");
  const t = empty();
  apply(t, { v: 1, seq: 4, thread_id: "th_1", task_id: null, run_id: null, ts: "2026-12-25T22:00:00Z", event: { type: "Custom", name: "question_withdrawn", value: { interrupt_id: "int_1" } } } as never);
  expect(t.items.some((i) => i.kind === "note" && (i.text ?? "").includes("took it as a no"))).toBe(true);
});
