// The Context page, the cards that ask what to keep, and a task's own (docs/ux/standard.md §7)
// against a stub hub that remembers what it is told.
import { expect, open, test } from "nsh/test";

const HUB = "https://hub.test";
const SESSION = JSON.stringify({ token: "t", user: { id: "u", display_name: "Ada" }, org: { id: "o", name: "Lab" }, role: "owner" });
const NOW = Date.now();
const entry = (id: string, extra: Record<string, unknown> = {}) => ({
  id,
  project: "acme/site",
  kind: "decision",
  state: "kept",
  title: `Title ${id}`,
  body: `Body ${id}`,
  by: { id: "u", name: "Ada" },
  agent: null,
  thread_id: null,
  replaces: null,
  replaces_title: null,
  replaced_by: null,
  version: 1,
  created_at_ms: NOW,
  updated_at_ms: NOW,
  earlier: 0,
  ...extra,
});
const suggested = (id: string, extra: Record<string, unknown> = {}) => entry(id, { state: "suggested", by: null, agent: "claude-code", thread_id: "th_1", ...extra });

type Req = { method: string; url: string; body?: string | null };
type Stub = { status?: number; body?: unknown };
type App = Awaited<ReturnType<typeof open>>;
const threads = [{ thread_id: "th_1", title: "footer", machine_id: "ws_1", status: "idle" }];
const base: Record<string, Stub> = {
  [`GET ${HUB}/v1/machines`]: { body: { machines: [{ machine_id: "ws_1", name: "sandbox ws_1", presence: { state: "online" } }] } },
  [`GET ${HUB}/v1/threads`]: { body: { threads } },
  [`GET ${HUB}/v1/workspaces`]: { body: { workspaces: [{ workspace_id: "ws_1", name: "footer", run_state: "running", instance: "standard-2", egress: [], repos: [{ repo: "acme/site", dir: "site", work_branch: "sm/footer" }], launch_thread_id: "th_1", login_from: null }] } },
  [`GET ${HUB}/v1/threads/th_1/links`]: { body: { links: [] } },
};
/** The hub's context routes over a list, noting each write. */
const hub = (list: ReturnType<typeof entry>[], wordings: Record<string, unknown[]> = {}) => {
  const sent: { act: string; body: Record<string, unknown> }[] = [];
  const read = (r: Req) => (r.body ? (JSON.parse(r.body) as Record<string, unknown>) : {});
  const on = (act: string, change: (body: Record<string, unknown>) => unknown) => (r: Req) => {
    const body = read(r);
    sent.push({ act, body });
    return { body: change(body) ?? {} };
  };
  const network: Record<string, Stub | ((r: Req) => Stub)> = {
    ...base,
    [`GET ${HUB}/v1/context`]: () => ({ body: { entries: list } }),
    [`GET ${HUB}/v1/threads/th_1/context`]: () => ({ body: { note: "Kept for acme/site:\n- One price table", projects: ["acme/site"], entries: list.filter((e) => e.thread_id === "th_1") } }),
    [`POST ${HUB}/v1/context`]: on("create", (body) => {
      const made = entry(`new_${list.length}`, { ...body, project: body.project ?? "acme/site" });
      list.push(made);
      return made;
    }),
  };
  for (const e of [...list]) {
    const find = () => list.find((x) => x.id === e.id)!;
    network[`PATCH ${HUB}/v1/context/${e.id}`] = on(`edit ${e.id}`, (body) => Object.assign(find(), body));
    for (const [act, state] of [["keep", "kept"], ["retire", "retired"]]) network[`POST ${HUB}/v1/context/${e.id}/${act}`] = on(`${act} ${e.id}`, (body) => Object.assign(find(), body, { state }));
    network[`POST ${HUB}/v1/context/${e.id}/dismiss`] = on(`dismiss ${e.id}`, () => void list.splice(list.indexOf(find()), 1));
    network[`DELETE ${HUB}/v1/context/${e.id}`] = on(`erase ${e.id}`, () => void list.splice(list.indexOf(find()), 1));
    network[`GET ${HUB}/v1/context/${e.id}/earlier`] = () => ({ body: { wordings: wordings[e.id] ?? [] } });
  }
  return { network: network as Record<string, Stub>, sent };
};
const storage = { "sm.hub": HUB, "sm.session": SESSION };
const wide = (network: Record<string, Stub>) => ({ storage, network, width: 1440, height: 900 });
const toContext = async (app: App) => {
  await app.waitFor("id:context-open");
  await app.press("id:context-open");
  await app.waitFor("id:context-page");
};

test("a hub without shared context shows nothing about it", async () => {
  const off = { ...base, [`GET ${HUB}/v1/context`]: { status: 404, body: { error: { code: "not_found", message: "no such route" } } } };
  const app = await open("../App.tsx", wide(off));
  await app.waitFor("id:session-th_1");
  await app.press("id:session-th_1");
  await app.waitFor("id:composer");
  expect(app.shows("id:context-open")).toBe(false);
  expect(app.shows("id:task-note")).toBe(false);
});

test("the page lists what is kept by kind, and a suggestion shows whole before it is kept", async () => {
  const { network, sent } = hub([
    entry("d1", { title: "One price table" }),
    entry("p1", { kind: "plan", title: "Move billing", updated_at_ms: NOW - 40 * 86_400_000 }),
    entry("i1", { kind: "idea", title: "Yearly plans" }),
    suggested("s1", { title: "Invoices read it too", body: "Both pages call prices.ts." }),
  ]);
  const app = await open("../App.tsx", wide(network));
  await app.waitUntil(() => app.accessibility("id:context-open")?.label === "Context. 1 waiting for you");
  await toContext(app);
  await app.waitFor("id:suggestion-s1");
  expect(app.shows("text:Both pages call prices.ts.")).toBe(true);
  expect(app.shows("id:entry-d1") && app.shows("id:entry-p1") && app.shows("id:entry-i1")).toBe(true);
  expect(app.shows("id:entry-stale-p1")).toBe(true);
  expect(app.shows("id:entry-stale-d1")).toBe(false);
  await app.press("id:suggestion-keep-s1");
  await app.waitFor("id:entry-s1");
  expect(app.shows("id:suggestion-s1")).toBe(false);
  // What was on the card is what is kept, at the version that was read.
  expect(sent).toEqual([{ act: "keep s1", body: { kind: "decision", title: "Invoices read it too", body: "Both pages call prices.ts.", version: 1 } }]);
  await app.waitUntil(() => app.accessibility("id:context-open")?.label === "Context");
});

test("an entry is added, changed and retired", async () => {
  const { network, sent } = hub([entry("d1", { title: "One price table" })]);
  const app = await open("../App.tsx", wide(network));
  await toContext(app);
  await app.waitFor("id:entry-d1");
  await app.press("id:context-add");
  await app.waitFor("id:context-editor");
  await app.press("id:context-save");
  await app.waitFor("id:context-problem");
  await app.press("id:context-kind-plan");
  await app.type("id:context-line", "Ship yearly plans in March");
  await app.press("id:context-save");
  await app.waitFor("id:entry-new_1");
  expect(sent[0]).toEqual({ act: "create", body: { kind: "plan", title: "Ship yearly plans in March", body: "", project: "acme/site" } });
  await app.press("id:entry-open-d1");
  await app.press("id:entry-retire-d1");
  await app.waitFor("id:retire-dialog");
  await app.press("id:retire-confirm");
  await app.waitFor("id:context-older");
  expect(app.shows("id:entry-d1")).toBe(false);
  expect(sent[1].act).toBe("retire d1");
});

test("words typed while someone else changed the entry are kept, and a replacement says so", async () => {
  const { network, sent } = hub([entry("d1", { title: "One price table" }), suggested("s1", { title: "Two price tables", replaces: "d1", replaces_title: "One price table" })]);
  let first = true;
  const patch = network[`PATCH ${HUB}/v1/context/d1`] as unknown as (r: Req) => Stub;
  (network as Record<string, unknown>)[`PATCH ${HUB}/v1/context/d1`] = (r: Req) => {
    if (!first) return patch(r);
    first = false;
    return { status: 409, body: { error: { code: "conflict", message: "changed" } } };
  };
  const app = await open("../App.tsx", wide(network));
  await toContext(app);
  await app.waitFor("id:suggestion-old-s1");
  expect(app.shows("text:Replaces: One price table")).toBe(true);
  await app.press("id:entry-open-d1");
  await app.press("id:entry-edit-d1");
  await app.waitFor("id:context-editor");
  // Typed after what is there.
  await app.type("id:context-line", " for all");
  await app.press("id:context-save");
  await app.waitFor("id:context-problem");
  expect(app.shows("id:context-editor")).toBe(true);
  await app.press("id:context-save");
  await app.waitUntil(() => !app.shows("id:context-editor"));
  expect(sent[0].body.title).toBe("One price table for all");
});

test("what an entry said before can be read, and used again", async () => {
  const was = { version: 1, kind: "decision", title: "Two price tables", body: "One per page.", changed_by: { id: "u", name: "Ada" }, changed_at_ms: NOW };
  const { network, sent } = hub([entry("d1", { title: "One price table", version: 2, earlier: 1 }), entry("d2")], { d1: [was] });
  const app = await open("../App.tsx", wide(network));
  await toContext(app);
  await app.waitFor("id:entry-d2");
  await app.press("id:entry-open-d2");
  expect(app.shows("id:entry-earlier-d2")).toBe(false);
  await app.press("id:entry-open-d1");
  await app.press("id:entry-earlier-d1");
  await app.waitFor("id:wording-1");
  expect(app.shows("text:One per page.")).toBe(true);
  await app.press("id:wording-use-1");
  await app.waitFor("id:context-editor");
  await app.press("id:context-save");
  await app.waitUntil(() => !app.shows("id:context-editor"));
  expect(sent).toEqual([{ act: "edit d1", body: { kind: "decision", title: "Two price tables", body: "One per page.", version: 2 } }]);
});

test("an entry is deleted for good only after a second press", async () => {
  const { network, sent } = hub([entry("d1"), entry("d2")]);
  const app = await open("../App.tsx", wide(network));
  await toContext(app);
  await app.waitFor("id:entry-d1");
  await app.press("id:entry-open-d1");
  await app.press("id:entry-erase-d1");
  await app.waitFor("id:erase-dialog");
  expect(sent).toEqual([]);
  await app.press("id:erase-confirm");
  await app.waitUntil(() => !app.shows("id:entry-d1"));
  expect(sent.map((s) => s.act)).toEqual(["erase d1"]);
  expect(app.shows("id:entry-d2")).toBe(true);
});

test("a save whose answer never came is sent again as the same save", async () => {
  const { network } = hub([entry("d1")]);
  const keys: unknown[] = [];
  let first = true;
  const post = network[`POST ${HUB}/v1/context`] as unknown as (r: Req) => Stub;
  (network as Record<string, unknown>)[`POST ${HUB}/v1/context`] = (r: Req & { headers?: Record<string, string> }) => {
    keys.push(r.headers?.["idempotency-key"]);
    if (!first) return post(r);
    first = false;
    return { status: 502, body: {} };
  };
  const app = await open("../App.tsx", wide(network));
  await toContext(app);
  await app.waitFor("id:context-add");
  await app.press("id:context-add");
  await app.waitFor("id:context-line");
  await app.type("id:context-line", "Once");
  await app.press("id:context-save");
  await app.waitFor("id:context-problem");
  await app.press("id:context-save");
  await app.waitFor("id:entry-new_1");
  expect(keys.length).toBe(2);
  expect(typeof keys[0]).toBe("string");
  expect(keys[1]).toBe(keys[0]);
});

test("a task shows what it was told first and what its agent suggests", async () => {
  const { network, sent } = hub([suggested("s1", { title: "Invoices read it too" }), suggested("s2", { title: "Not this" })]);
  const app = await open("../App.tsx", { storage, network });
  await app.waitFor("id:session-th_1");
  await app.press("id:session-th_1");
  await app.waitFor("id:suggestion-s1");
  await app.press("id:suggestion-dismiss-s2");
  await app.waitUntil(() => !app.shows("id:suggestion-s2"));
  await app.press("id:suggestion-edit-s1");
  // A sheet on phones.
  await app.waitFor("id:context-line");
  await app.type("id:context-line", ", since March");
  await app.press("id:context-save");
  await app.waitUntil(() => !app.shows("id:suggestion-s1"));
  expect(sent.map((s) => s.act)).toEqual(["dismiss s2", "keep s1"]);
  expect(sent[1].body.title).toBe("Invoices read it too, since March");
  await app.press("id:task-note");
  await app.waitFor("id:task-note-text");
});
