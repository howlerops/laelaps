// The signed-in shell (docs/ux/standard.md §5) against a stub hub: two panes from 900 points wide,
// the phone's grouped home below; the status vocabulary on every row; the account menu; the
// appearance setting; the palette.
import { expect, open, test } from "nsh/test";

const HUB = "https://hub.test";
const SESSION = JSON.stringify({ token: "t", user: { id: "u", display_name: "Ada" }, org: { id: "o", name: "Lab" }, role: "owner" });
const machines = [
  { machine_id: "m_1", name: "laptop", presence: { state: "online" } },
  { machine_id: "m_2", name: "build-box", presence: { state: "offline" } },
];
const threads = [
  {
    thread_id: "th_wait",
    title: "pricing page",
    machine_id: "m_1",
    status: "waiting",
    pending_interrupts: [{ interrupt_id: "int_1", kind: "permission", title: "Allow pnpm db:migrate", options: [{ option_id: "allow", name: "Allow" }, { option_id: "reject", name: "Deny" }] }],
  },
  { thread_id: "th_run", title: "website", machine_id: "m_1", status: "running" },
  { thread_id: "th_idle", title: "core", machine_id: "m_2", status: "idle" },
];
const network = {
  [`GET ${HUB}/v1/machines`]: { body: { machines } },
  [`GET ${HUB}/v1/threads`]: { body: { threads } },
};
const storage = (extra: Record<string, string> = {}) => ({ "sm.hub": HUB, "sm.session": SESSION, ...extra });
type App = Awaited<ReturnType<typeof open>>;
const label = (app: App, selector: string) => app.accessibility(selector)?.label ?? null;

test("wide: the sidebar has what waits for you, your tasks, your own computers, and the account", async () => {
  const app = await open("../App.tsx", { storage: storage(), network, width: 1440, height: 900 });
  await app.waitFor("id:sidebar");
  await app.waitFor("id:needs-th_wait");
  await app.waitFor("id:session-th_run");
  await app.waitFor("id:session-th_idle");
  expect(label(app, "id:presence-m_1")).toBe("Online");
  expect(label(app, "id:presence-m_2")).toBe("Offline");
  expect(label(app, "id:status-th_run")).toBe("Working");
  expect(label(app, "id:status-th_wait")).toBe("Waiting for you");
  expect(app.count("text:Waiting for you")).toBeGreaterThan(0);
  expect(app.count("text:Laelaps")).toBe(1);
  // Nothing selected: the main pane lists what needs you, with its approval.
  await app.waitFor("id:open-th_wait");
  await app.waitFor("id:answer-int_1-allow");
  // No old tab row ("[Inbox]") (standard §5).
  expect(app.texts().some((t) => /^\[(Inbox|Machines|Sessions)/.test(t))).toBe(false);
  expect(app.shows("id:tab-sessions")).toBe(false);
  // A session opens in the main pane beside the sidebar; Close goes home.
  await app.press("id:session-th_run");
  await app.waitFor("id:composer");
  expect(app.shows("id:sidebar")).toBe(true);
  await app.press("id:back");
  await app.waitFor("id:open-th_wait");
});

test("narrow: the phone home has one list of tasks, then your own computers", async () => {
  const app = await open("../App.tsx", { storage: storage(), network });
  await app.waitUntil(() => label(app, "id:account") === "Account: Ada");
  expect(app.shows("id:sidebar")).toBe(false);
  await app.waitFor("id:open-th_wait");
  await app.waitFor("id:session-th_run");
  await app.waitFor("id:machine-m_2");
  const texts = app.texts();
  const at = (t: string) => texts.indexOf(t);
  expect(at("Waiting for you") >= 0 && at("Waiting for you") < at("Working")).toBe(true);
  expect(at("Working") < at("Earlier")).toBe(true);
  expect(at("Earlier") < at("Your own computers")).toBe(true);
  // A session is a page of its own with a back chevron.
  await app.press("id:session-th_run");
  await app.waitFor("id:composer");
  await app.press("id:back");
  await app.waitFor("id:open-th_wait");
});

test("the account menu has Members, Notifications and Sign out", async () => {
  const app = await open("../App.tsx", { storage: storage(), network, width: 1440, height: 900 });
  await app.press("id:account");
  await app.waitFor("id:members");
  await app.waitFor("id:notifications");
  await app.press("id:signout");
  await app.waitFor("text:Email me a link");
});

test("an open menu stays through the list's next read, with nothing signed in for cloud work yet", async () => {
  const app = await open("../App.tsx", { storage: storage(), network: { ...network, [`GET ${HUB}/v1/workspaces`]: { body: { workspaces: [] } } }, width: 390, height: 844 });
  const reads = () => (app.requests() as { method: string; url: string }[]).filter((r) => r.method === "GET" && r.url === `${HUB}/v1/machines`).length;
  await app.waitFor("text:Not signed in yet");
  await app.press("id:account");
  await app.waitFor("id:notifications");
  const before = reads();
  for (let i = 0; i < 80 && reads() === before; i++) await app.wait(100);
  expect(reads() > before).toBe(true);
  await app.wait(200);
  expect(app.shows("id:notifications")).toBe(true);
});

test("the appearance setting is kept, and dark is the default", async () => {
  const app = await open("../App.tsx", { storage: storage(), network, width: 1440, height: 900 });
  await app.press("id:settings");
  await app.waitFor("id:appearance-dark");
  expect(app.accessibility("id:appearance-dark")?.selected).toBe(true);
  await app.press("id:appearance-light");
  // Kept with the profile version it was chosen over (none here): config/profile.ts.
  await app.waitUntil(() => JSON.parse(app.storage()["sm.appearance"] ?? "{}").appearance === "light");
  expect(app.accessibility("id:appearance-light")?.selected).toBe(true);
});

test("the palette lists the sessions and the actions", async () => {
  const app = await open("../App.tsx", { storage: storage(), network, width: 1440, height: 900 });
  await app.waitFor("id:session-th_run");
  await app.press("id:palette-open");
  await app.waitFor("id:palette");
  await app.waitFor("text:Add a computer");
  await app.waitFor("text:website");
});

for (const size of [{ width: 1440, height: 900 }, { width: 390, height: 844 }]) {
  test(`${size.width}: the conversation about an idea goes by the idea's title and opens its page`, async () => {
    const idea = { id: "id_1", title: "Sorting, step by step", body: "One.", version: 2, version_id: "iv_2", by: { id: "u", name: "Ada" }, created_at_ms: 1, updated_at_ms: 1 };
    const about = (id: string, now: boolean) => ({ thread_id: id, title: "an app that shows how sorting works", machine_id: "m_1", status: "idle", idea: { id: "id_1", title: idea.title, now } });
    const net = {
      ...network,
      [`GET ${HUB}/v1/threads`]: { body: { threads: [about("th_now", true), about("th_old", false)] } },
      [`GET ${HUB}/v1/ideas`]: { body: { ideas: [{ ...idea, body: undefined }], next: null } },
      [`GET ${HUB}/v1/ideas/id_1`]: { body: idea },
    };
    const app = await open("../App.tsx", { storage: storage(), network: net, ...size });
    await app.waitFor("id:session-th_now");
    expect(app.texts()).not.toContain("an app that shows how sorting works");
    expect(app.count("text:Sorting, step by step")).toBeGreaterThan(1);
    await app.press("id:session-th_now");
    await app.waitFor("id:idea-page-id_1");
    await app.waitFor("id:ask-panel");
    expect(app.shows("id:composer")).toBe(false);
    // One that a newer conversation took the place of is only there as a task.
    // On a phone the way there is over the page and the list of ideas.
    if (size.width < 900) for (const _ of [1, 2, 3]) await app.press("id:back");
    await app.waitFor("id:session-th_old");
    await app.press("id:session-th_old");
    await app.waitFor("id:composer");
  });
}
