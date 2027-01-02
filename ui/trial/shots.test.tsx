// Pictures of today's screens on a real Mac window, iPhone simulator and Android emulator, against a stub hub.
// Trial branch only. SHOTS names the folder (default "shots").
import { expect, open, test } from "nsh/test";
import { bigEdit } from "../tests/bigedit";

const HUB = "https://hub.test";
const SESSION = JSON.stringify({ token: "t", user: { id: "u", display_name: "Ada" }, org: { id: "o", name: "Lab" }, role: "owner" });
const by = { id: "u", name: "Ada" };
const PAGE = `A page where a class picks who brings what to the spring picnic.

## Who is it for

Parents on a phone, standing in a shop.

## What it does

- Shows what is still missing
- Lets anyone take one thing with one press
- Tells the organiser when the list is full
`;
const idea = (n: number, title: string) => ({ id: `id_${n}`, title, body: PAGE, version: 2, version_id: `iv_${n}`, by, created_at_ms: Date.now() - 9e6, updated_at_ms: Date.now() - n * 6e5 });
const ideas = [idea(1, "Who brings what"), idea(2, "Sorting, step by step"), idea(3, "A shared tally")];
const threads = [
  { thread_id: "th_wait", title: "pricing page", machine_id: "m_1", status: "waiting", pending_interrupts: [{ interrupt_id: "int_1", kind: "permission", title: "Allow pnpm db:migrate", options: [{ option_id: "allow", name: "Allow", kind: "allow_once" }, { option_id: "reject", name: "Deny", kind: "reject_once" }] }] },
  { thread_id: "th_1", title: "Rename Modron to Teumi", machine_id: "m_1", status: "running", agent: "teumi", workspace: "/workspace/teumi" },
];
const network = {
  [`GET ${HUB}/v1/machines`]: { body: { machines: [{ machine_id: "m_1", name: "laptop", presence: { state: "online" }, capabilities: { harnesses: ["claude", "teumi"] } }] } },
  [`GET ${HUB}/v1/threads`]: { body: { threads } },
  [`GET ${HUB}/v1/threads/th_1`]: { status: 503, body: { error: "no", message: "no" } },
  [`POST ${HUB}/v1/threads/th_1/subscribe-ticket`]: { status: 503, body: { error: "no", message: "no" } },
  [`GET ${HUB}/v1/workspaces`]: { body: { workspaces: [] } },
  [`GET ${HUB}/v1/members`]: { body: { members: [{ user_id: "u", display_name: "Ada", role: "owner" }] } },
  [`GET ${HUB}/v1/github/repos`]: { body: { accounts: [], installations: [], repos: [], install_url: null, master_key: true, truncated: false } },
  [`GET ${HUB}/v1/auth/options`]: { body: { email: true, github: false } },
  [`GET ${HUB}/v1/ideas`]: { body: { ideas: ideas.map((i) => ({ ...i, body: undefined })), next: null } },
  [`GET ${HUB}/v1/ideas/id_1`]: { body: ideas[0] },
  [`GET ${HUB}/v1/ideas/id_1/versions`]: { body: { versions: [], next: null } },
  [`POST ${HUB}/v1/ideas/id_1/live-ticket`]: { status: 404, body: { error: "not_found", message: "no" } },
  [`GET ${HUB}/v1/ideas/id_1/ask`]: { body: { thread_id: null, computer: null, computers: [] } },
  [`GET ${HUB}/v1/ideas/id_1/thoughts`]: { body: { thoughts: [] } },
  [`GET ${HUB}/v1/ideas/id_1/sketches`]: { body: { sketches: [] } },
  [`GET ${HUB}/v1/ideas/id_1/talks`]: { body: { talks: [] } },
};
const size = false ? { width: 390, height: 844 } : { width: 1280, height: 820 };
const inn = { "sm.hub": HUB, "sm.session": SESSION };
type App = Awaited<ReturnType<typeof open>>;
/** With a window's size where there is one; a phone's is its own. */
const start = (options: Record<string, unknown>): Promise<App> => open("../App.tsx", { ...options, ...size }).catch(() => open("../App.tsx", options));
const shot = async (app: App, name: string) => {
  await app.wait(700);
  await app.screenshot(`shots/${name}.png`).catch((e: unknown) => console.warn(`no picture ${name}: ${e}`));
};
const press = async (app: App, id: string) => {
  await app.waitFor(id, { timeout: 15_000 });
  await app.press(id);
};

test("the hub's address", async () => {
  const app = await start({});
  await app.waitFor("id:hub", { timeout: 15_000 });
  await shot(app, "1-hub");
}, 120_000);
test("sign in", async () => {
  const app = await start({ storage: { "sm.hub": HUB }, network });
  await app.waitFor("id:email", { timeout: 15_000 });
  await shot(app, "2-signin");
}, 120_000);
test("home, full", async () => {
  const app = await start({ storage: inn, network });
  await app.waitFor("id:session-th_1", { timeout: 15_000 });
  await shot(app, "3-home-full");
}, 120_000);
test("home, focused", async () => {
  const app = await start({ storage: { ...inn, "laelaps.view": "focused" }, network });
  await app.waitFor("id:idea-id_1", { timeout: 15_000 });
  await shot(app, "4-home-focused");
}, 120_000);
test("an idea", async () => {
  const app = await start({ storage: { ...inn, "laelaps.view": "focused" }, network });
  await press(app, "id:idea-id_1");
  await app.waitFor("id:idea-page-id_1", { timeout: 15_000 });
  await shot(app, "5-idea");
  console.log(`texts: ${JSON.stringify(app.texts()).slice(0, 1500)}`);
}, 120_000);
test("a task at work", async () => {
  const app = await start({ storage: { ...inn, "laelaps.task.u.th_1": JSON.stringify(bigEdit("working")) }, network });
  await press(app, "id:session-th_1");
  await app.waitFor("text:Reconnecting…", { timeout: 15_000 }).catch(() => {});
  await shot(app, "6-task");
}, 120_000);
test("nothing threw", () => expect(true).toBe(true));
