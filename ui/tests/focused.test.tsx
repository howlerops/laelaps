// Focused or Full (docs/ux/standard.md §7, IDEA-028) against a stub hub: Focused opens on the ideas and
// keeps the rest one press away, nothing is out of reach in either, and the choice goes into the
// person's profile so that every device has it.
import { expect, open, test } from "nsh/test";

const HUB = "https://hub.test";
const SESSION = JSON.stringify({ token: "t", user: { id: "u", display_name: "Ada" }, org: { id: "o", name: "Lab" }, role: "owner" });
type Req = { method: string; url: string; body?: string | null; headers?: Record<string, string> };
const wait = {
  thread_id: "th_wait",
  title: "pricing page",
  machine_id: "m_1",
  status: "waiting",
  pending_interrupts: [{ interrupt_id: "int_1", kind: "permission", title: "Allow pnpm db:migrate", options: [{ option_id: "allow", name: "Allow" }, { option_id: "reject", name: "Deny" }] }],
};
const threads = [wait, { thread_id: "th_run", title: "website", machine_id: "m_1", status: "running" }];
const idea = (n: number) => ({ id: `id_${n}`, title: `Idea ${n}`, version: 1, version_id: `iv_${n}`, by: { id: "u", name: "Ada" }, created_at_ms: 1, updated_at_ms: n });

/** A hub with a profile it keeps. `conflicts`: how often it says another device was first. */
const hub = (more: { profile?: object; ideas?: object[]; threads?: object[]; conflicts?: number } = {}) => {
  let kept: { profile: object; version: number } | null = more.profile ? { profile: more.profile, version: 1 } : null;
  let conflicts = more.conflicts ?? 0;
  const puts: { body: { settings?: Record<string, unknown>; layout?: unknown }; ifMatch?: string }[] = [];
  const now = () => ({ profile: kept!.profile, version: kept!.version, updated_at_ms: 1, etag: `e${kept!.version}` });
  return {
    puts,
    network: {
      [`GET ${HUB}/v1/machines`]: { body: { machines: [{ machine_id: "m_1", name: "laptop", presence: { state: "online" } }] } },
      [`GET ${HUB}/v1/threads`]: { body: { threads: more.threads ?? threads } },
      [`GET ${HUB}/v1/workspaces`]: { body: { workspaces: [] } },
      [`GET ${HUB}/v1/github/repos`]: { body: { accounts: [], installations: [], repos: [], install_url: null, master_key: true, truncated: false } },
      [`GET ${HUB}/v1/auth/options`]: { body: { email: true, github: false } },
      [`GET ${HUB}/v1/ideas`]: { body: { ideas: more.ideas ?? [1, 2, 3, 4, 5, 6, 7].map(idea), next: null } },
      [`GET ${HUB}/v1/ui/profile`]: () => (kept ? { body: now() } : { status: 404, body: { error: "not_found", message: "no" } }),
      [`PUT ${HUB}/v1/ui/profile`]: (r: Req) => {
        const body = JSON.parse(r.body ?? "{}");
        puts.push({ body, ifMatch: r.headers?.["if-match"] });
        if (conflicts > 0) {
          conflicts -= 1;
          kept = { profile: { version: 1, settings: { times: "absolute" } }, version: (kept?.version ?? 0) + 1 };
          return { status: 412, body: { error: "precondition_failed", message: "changed" } };
        }
        kept = { profile: body, version: (kept?.version ?? 0) + 1 };
        return { body: { ...now(), profile: undefined } };
      },
    },
  };
};
const storage = (extra: Record<string, string> = {}) => ({ "sm.hub": HUB, "sm.session": SESSION, ...extra });
const FOCUSED = { "laelaps.view": "focused" };
const wide = { width: 1440, height: 900 };
const phone = { width: 390, height: 844 };
type App = Awaited<ReturnType<typeof open>>;
/** From the top of the page. */
const above = (app: App, a: string, b: string) => (app.layout(a)?.y ?? 0) < (app.layout(b)?.y ?? 0);

test("focused, wide: ideas first, and what waits for you", async () => {
  const app = await open("../App.tsx", { storage: storage(FOCUSED), network: hub().network, ...wide });
  await app.waitFor("id:idea-new");
  await app.waitFor("id:idea-id_1");
  await app.waitFor("id:open-th_wait");
  // Five ideas, and the way to all of them.
  expect(app.shows("id:idea-id_5")).toBe(true);
  expect(app.shows("id:idea-id_6")).toBe(false);
  await app.waitFor("id:home-ideas-all");
  // The rest is not in the way.
  for (const id of ["task-box", "machine-m_1", "device", "computer-open"]) expect(app.shows(`id:${id}`)).toBe(false);
  // A question on the home names no computer.
  expect(app.texts().some((t) => t.includes("laptop"))).toBe(false);
  // It is one press away.
  await app.press("id:more-open");
  await app.waitFor("id:machine-m_1");
  await app.waitFor("id:device");
  await app.waitFor("id:computer-open");
  expect(app.count("text:Have code written")).toBe(1);
  await app.press("id:new-task");
  await app.waitFor("id:task-box");
  await app.waitFor("id:idea-new");
  expect(app.shows("id:task-agent-chip")).toBe(false);
});

test("focused, on a phone: the same, in one column", async () => {
  const app = await open("../App.tsx", { storage: storage(FOCUSED), network: hub().network, ...phone });
  await app.waitFor("id:idea-new");
  await app.waitFor("id:open-th_wait");
  await app.waitFor("id:idea-id_1");
  expect(above(app, "id:open-th_wait", "id:idea-id_1")).toBe(true);
  expect(above(app, "id:idea-id_1", "id:session-th_run")).toBe(true);
  for (const id of ["task-box", "machine-m_1", "computer-open"]) expect(app.shows(`id:${id}`)).toBe(false);
  await app.press("id:more-open");
  await app.waitFor("id:machine-m_1");
  await app.waitFor("id:computer-open");
  await app.press("id:view-all");
  await app.waitFor("id:task-box");
  expect(app.shows("id:idea-new")).toBe(false);
});

test("New task in the palette opens the task box, and its words keep it open", async () => {
  const app = await open("../App.tsx", { storage: storage(FOCUSED), network: hub().network, ...wide });
  await app.waitFor("id:idea-new");
  await app.press("id:new-task");
  await app.waitFor("id:task-box");
  await app.type("id:home-prompt", "add a page");
  await app.press("id:settings");
  await app.waitFor("id:view-focused");
  await app.press("id:back");
  await app.waitFor("id:task-box");
});

test("everything the palette has in Full, it has in Focused", async () => {
  const names = async (view: string) => {
    const app = await open("../App.tsx", { storage: storage({ "laelaps.view": view }), network: hub().network, ...wide });
    await app.waitFor("id:session-th_run");
    await app.waitFor("id:ideas-open");
    await app.press("id:palette-open");
    await app.waitFor("text:Show or hide the sidebar");
    // The two that change the view name what they do from here.
    return app.texts().filter((t) => ["Add a computer", "New task", "Your computer", "Task copies", "Ideas", "Members", "Settings", "Show or hide the sidebar", "laptop"].includes(t));
  };
  expect([...new Set(await names("focused"))].sort()).toEqual([...new Set(await names("full"))].sort());
});

test("the choice goes into the profile, beside what is there, and applies at once", async () => {
  const at = hub({ profile: { version: 1, settings: { times: "absolute" }, layout: { home: { row: ["status", "title"] } } } });
  const app = await open("../App.tsx", { storage: storage(), network: at.network, ...wide });
  await app.waitFor("id:task-box");
  await app.waitUntil(() => !!app.storage()["sm.uiProfile"]);
  await app.press("id:settings");
  await app.press("id:view-focused");
  await app.waitUntil(() => app.accessibility("id:view-focused")?.selected === true);
  await app.waitUntil(() => at.puts.length === 1);
  expect(at.puts[0].body).toEqual({ version: 1, settings: { times: "absolute", view: "focused" }, layout: { home: { row: ["status", "title"] } } });
  expect(at.puts[0].ifMatch).toBe('"e1"');
  await app.press("id:back");
  await app.waitFor("id:idea-new");
});

test("another device that was first keeps its change, and so does this one", async () => {
  const at = hub({ profile: { version: 1 }, conflicts: 1 });
  const app = await open("../App.tsx", { storage: storage(), network: at.network, ...wide });
  await app.waitUntil(() => !!app.storage()["sm.uiProfile"]);
  await app.press("id:settings");
  await app.press("id:view-focused");
  await app.waitUntil(() => at.puts.length === 2);
  expect(at.puts[1].body.settings).toEqual({ times: "absolute", view: "focused" });
  await app.waitUntil(() => app.accessibility("id:view-focused")?.selected === true);
});

test("a device that was not asked follows the profile", async () => {
  const app = await open("../App.tsx", { storage: storage(), network: hub({ profile: { version: 1, settings: { view: "focused" } } }).network, ...phone });
  await app.waitFor("id:idea-new");
  expect(app.shows("id:how-much")).toBe(false);
});

test("somebody with nothing yet is asked once how much to see", async () => {
  const at = hub({ ideas: [], threads: [] });
  const app = await open("../App.tsx", { storage: storage(), network: at.network, ...phone });
  await app.waitFor("id:how-much");
  await app.press("id:how-much-focused");
  await app.waitFor("id:idea-new");
  expect(app.shows("id:how-much")).toBe(false);
  await app.waitUntil(() => at.puts.length === 1);
  // Somebody with tasks was here before: they are not asked.
  const old = await open("../App.tsx", { storage: storage(), network: hub({ ideas: [] }).network, ...phone });
  await old.waitFor("id:open-th_wait");
  expect(old.shows("id:how-much")).toBe(false);
});

test("New task asks for the repo, and says the rest in one line that opens", async () => {
  const app = await open("../App.tsx", { storage: storage(FOCUSED), network: hub().network, ...phone });
  await app.waitFor("id:idea-new");
  await app.press("id:code-open");
  await app.press("id:task-full");
  await app.waitFor("id:row-more");
  await app.waitFor("id:row-repo-1");
  for (const id of ["row-agent", "row-pays", "row-checks", "row-name"]) expect(app.shows(`id:${id}`)).toBe(false);
  await app.press("id:row-more");
  for (const id of ["row-agent", "row-pays", "row-checks", "row-name"]) await app.waitFor(`id:${id}`);
});

test("a question folds its command only in the task's own copy, and never one that can delete", async () => {
  const app = await open("./ApprovalAlone.tsx", { network: {} });
  await app.waitFor("id:exact-copy");
  expect(app.shows("id:command-copy")).toBe(false);
  // On a computer of theirs, and where something can go, the command shows at once.
  for (const id of ["mine", "danger"]) {
    expect(app.shows(`id:command-${id}`)).toBe(true);
    expect(app.shows(`id:exact-${id}`)).toBe(false);
  }
  await app.press("id:exact-copy");
  await app.waitFor("id:command-copy");
  expect(app.shows("id:exact-copy")).toBe(false);
});

test("a choice made before the profile was read never writes over the one on the hub", async () => {
  // Offline for the profile only: nobody knows what is there, so nothing is sent.
  const deaf = hub({ profile: { version: 1, settings: { times: "absolute" } } });
  const app = await open("../App.tsx", { storage: storage(FOCUSED), network: { ...deaf.network, [`GET ${HUB}/v1/ui/profile`]: { status: 503, body: {} } }, ...wide });
  await app.waitFor("id:more-open");
  await app.press("id:more-open");
  await app.press("id:view-all");
  await app.waitFor("id:task-box");
  await app.waitFor("text:Kept on this device. Your other devices keep what they show.");
  expect(deaf.puts.length).toBe(0);
});

test("the choice leaves the look somebody picked in the app as it is", async () => {
  const at = hub({ profile: { version: 1, settings: { appearance: "dark", view: "focused" } } });
  const app = await open("../App.tsx", { storage: storage({ "sm.appearance": JSON.stringify({ appearance: "light", over: "e1" }) }), network: at.network, ...wide });
  await app.waitFor("id:more-open");
  await app.press("id:more-open");
  await app.press("id:view-all");
  await app.waitUntil(() => at.puts.length === 1);
  await app.waitUntil(() => JSON.parse(app.storage()["laelaps.view"] ?? "{}").over === "e2");
  expect(JSON.parse(app.storage()["sm.appearance"]!)).toEqual({ appearance: "light", over: "e2" });
});

test("the Send key goes to the box that has the focus", async () => {
  const at = hub();
  const made: string[] = [];
  const net = { ...at.network, [`POST ${HUB}/v1/ideas`]: (r: Req) => (made.push(JSON.parse(r.body!).body), { status: 201, body: { ...idea(9), body: "" } }), [`POST ${HUB}/v1/workspaces`]: () => (made.push("a task"), { status: 500, body: {} }) };
  const app = await open("../App.tsx", { storage: storage(FOCUSED), network: net, ...wide });
  await app.waitFor("id:new-task");
  await app.press("id:new-task");
  await app.waitFor("id:task-box");
  await app.type("id:home-prompt", "Fix the footer");
  await app.type("id:idea-new", "a sorting app");
  await app.keyboard.press("mod+enter");
  await app.waitUntil(() => made.length > 0);
  expect(made).toEqual(["a sorting app"]);
});

test("focused, on a phone: all ideas, and what was deleted, stay in reach", async () => {
  const few = await open("../App.tsx", { storage: storage(FOCUSED), network: hub({ ideas: [idea(1)] }).network, ...phone });
  await few.waitFor("id:idea-id_1");
  await few.waitFor("id:home-ideas-all");
  const none = await open("../App.tsx", { storage: storage(FOCUSED), network: hub({ ideas: [] }).network, ...phone });
  await none.waitFor("id:more-open");
  await none.press("id:more-open");
  await none.press("id:home-ideas-all");
  await none.waitFor("text:No ideas yet. Start one above.");
});
