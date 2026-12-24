// Phase 2 screens (docs/ux/standard.md §5–§7) against a stub hub: a machine's page, Approve a
// computer (OtpInput, the origin panel, the link's code only shown), Members (role Select, Remove
// behind a confirm dialog, no invites), Settings (Members entry, the workspace image row), the keyboard (sidebar arrows, the
// next "needs you" shortcut, the palette's shortcut) and the transcript's diff.
import { expect, open, test } from "nsh/test";
import { diffLines, footerOf } from "../transcript";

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
});

test("Approve a computer: the code is typed, looked up, and its origin shown before Approve", async () => {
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

test("a phone shows Approve a computer as a sheet", async () => {
  const app = await open("../App.tsx", { storage, network, width: 390, height: 844 });
  await app.waitFor("id:device");
  await app.press("id:device");
  await app.waitFor("text:Approve a computer");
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
  // Tab past the palette button and the sidebar toggle to the first row, then walk with the arrows.
  for (let i = 0; i < 3; i += 1) await app.keyboard.press("tab");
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
  await app.waitFor("id:session-needs-you");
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
  await app.waitFor("text:Next that needs you");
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
