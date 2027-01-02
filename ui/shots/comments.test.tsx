// Comments and suggested changes on an idea's page (docs/ux/standard.md §7, client-api.md §5.21, IDEA-046)
// against a stub hub that keeps them as the hub does.
import { expect, open, test } from "nsh/test";
import { type Comment } from "../comments";

const HUB = "https://hub.test";
const ID = `${HUB}/v1/ideas/idea_a`;
const ADA = { id: "u", name: "Ada" };
const BO = { id: "u2", name: "Sam" };
const TEUMI = { ...ADA, agent: "teumi" };
const PAGE = "# Who\n\nFor bakers. They sell **bread** early.\n\n- Ten a month\n- Or free\n";
type Req = { method: string; url: string; body?: string | null };
type App = Awaited<ReturnType<typeof open>>;
type Said = Partial<Comment> & { by?: Comment["by"] };

const hub = (first: Said[] = [], body = PAGE, role = "owner") => {
  const page = { id: "idea_a", title: "Trips for three", body, version: 1, by: ADA as Record<string, unknown> };
  const all: Comment[] = [];
  const asked: Record<string, unknown>[] = [];
  const add = (said: Said) => {
    const one = { id: `idc_${all.length + 1}`, on: null, quote: "", before: "", after: "", words: "", change: null, state: "open", settled: null, asked: null, by: ADA, created_at_ms: Date.now() - 60_000, ...said } as Comment;
    all.push(one);
    return one;
  };
  first.forEach(add);
  const idea = () => ({ ...page, version_id: `iv_${page.version}`, comments: all.filter((c) => c.state === "open" && (!c.on || c.change !== null)).length, created_at_ms: 1, updated_at_ms: Date.now() });
  const read = (r: Req) => JSON.parse(r.body || "{}");
  const of = (r: Req) => all.find((c) => r.url.includes(`/${c.id}`))!;
  const none = { status: 404, body: { error: "not_found", message: "no" } };
  let refuse: unknown = null;
  const network: Record<string, unknown> = {
    [`GET ${HUB}/v1/machines`]: { body: { machines: [] } },
    [`GET ${HUB}/v1/threads`]: { body: { threads: [] } },
    [`GET ${HUB}/v1/workspaces`]: { body: { workspaces: [] } },
    [`GET ${HUB}/v1/github/repos`]: { body: { accounts: [], installations: [], repos: [], install_url: null, master_key: true, truncated: false } },
    [`GET ${HUB}/v1/auth/options`]: { body: { email: true, github: false } },
    [`GET ${HUB}/v1/ideas`]: () => ({ body: { ideas: [{ ...idea(), body: undefined }], next: null } }),
    [`GET ${ID}`]: () => ({ body: idea() }),
    [`POST ${ID}/versions`]: (r: Req) => {
      Object.assign(page, { body: read(r).body, version: page.version + 1, by: ADA });
      return { body: idea() };
    },
    [`GET ${ID}/detours`]: { body: { of: null, detours: [] } },
    [`GET ${ID}/thoughts`]: { body: { thoughts: [] } },
    [`GET ${ID}/talks`]: { body: { talks: [] } },
    [`GET ${ID}/sketches`]: { body: { sketches: [] } },
    [`GET ${ID}/files`]: { body: { files: [], deleted: [], arriving: [], reader: false } },
    [`POST ${ID}/live-ticket`]: none,
    [`GET ${ID}/ask`]: { body: { thread_id: null, computer: { id: "m", name: "mac", presence: "online" }, computers: [{ id: "m", name: "mac", presence: "online" }] } },
    [`POST ${ID}/ask`]: (r: Req) => {
      asked.push(read(r));
      return { status: 500, body: { error: "down", message: "down" } };
    },
    [`GET ${ID}/comments`]: () => ({ body: { comments: all } }),
    [`POST ${ID}/comments`]: (r: Req) => {
      if (refuse) return refuse;
      const said = read(r);
      const on = all.find((c) => c.id === said.on);
      if (on?.state === "done") Object.assign(on, { state: "open", settled: null });
      return { status: 201, body: add({ ...said, created_at_ms: Date.now() }) };
    },
    [`POST ${ID}/comments/*/state`]: (r: Req) => {
      const { state } = read(r);
      return { body: Object.assign(of(r), { state, settled: state === "open" ? null : { by: ADA, at_ms: Date.now() } }) };
    },
    [`POST ${ID}/comments/*/accept`]: (r: Req) => {
      const c = of(r);
      if (!page.body.includes(c.quote)) return { status: 409, body: { error: "words_changed", message: "no" } };
      Object.assign(page, { body: page.body.replace(c.quote, c.change!), version: page.version + 1, by: { ...ADA, accepted: c.by } });
      Object.assign(c, { state: "accepted", settled: { by: ADA, at_ms: Date.now() } });
      return { body: { comment: c, idea: idea() } };
    },
    [`DELETE ${ID}/comments/*`]: (r: Req) => {
      const { id } = of(r);
      for (let n = all.length - 1; n >= 0; n--) if (all[n]!.id === id || all[n]!.on === id) all.splice(n, 1);
      return { body: { id, deleted: true } };
    },
  };
  const session = JSON.stringify({ token: "t", user: { id: "u", display_name: "Ada" }, org: { id: "o", name: "Lab" }, role });
  return { network: network as never, session, page, all, add, asked, refuses: (answer: unknown) => (refuse = answer) };
};

const sizes = { wide: { width: 1440, height: 1100 }, phone: { width: 390, height: 844 } };
const press = async (app: App, id: string) => {
  await app.waitFor(id);
  await app.press(id);
};
const says = (app: App, words: string) => app.waitUntil(() => app.texts().some((t) => t.includes(words)));
const start = async (at: ReturnType<typeof hub>, size: keyof typeof sizes = "wide") => {
  const app = await open("../App.tsx", { storage: { "sm.hub": HUB, "sm.session": at.session }, network: at.network, ...sizes[size] });
  await press(app, "id:ideas-open");
  await press(app, "id:idea-idea_a");
  await app.waitFor("id:idea-text");
  return app;
};

/** The page alone in a Mac's window: a mouse selects there, and no finger does. */
const onMac = async (at: ReturnType<typeof hub>) => {
  const app = await open("../tests/CommentsAlone.tsx", { platform: "macos", network: at.network, ...sizes.wide });
  await app.waitFor("id:idea-text");
  return app;
};


const TRIP = "Plan a trip with a few friends in one place, and split what it costs.\n\n## What it does\n\n- Everyone adds places they want to go, and the group picks\n- Each cost says who paid and who it was for\n- At the end it shows who owes whom\n\n## Guesses\n\n- Nobody pays inside the app\n";
const said: Said[] = [
  { quote: "Everyone adds places they want to go, and the group picks", before: "- ", after: "\n- Each cost", words: "What if nobody can agree?", by: BO },
  { quote: "", on: "idc_1", words: "Then the one who booked picks.", by: ADA },
  { quote: "At the end it shows who owes whom", before: "- ", after: "\n\n## Guesses", words: "So nobody has to ask for money.", change: "At the end it shows who owes whom, with one reminder", by: TEUMI as never },
  { quote: "Nobody pays inside the app", before: "- ", after: "\n", words: "Right for now.", by: BO },
];
const box = { desktop: { width: 1280, height: 1000 }, phone: { width: 390, height: 844 } };
for (const scheme of ["light", "dark"] as const)
  for (const [size, at] of Object.entries(box))
    test(`${scheme} ${size}`, async () => {
      const stub = hub(said, TRIP);
      const app = await open("../App.tsx", { storage: { "sm.hub": HUB, "sm.session": stub.session, "laelaps.setup": "skipped", "sm.appearance": JSON.stringify({ appearance: scheme }) }, network: stub.network, ...at } as never);
      const shot = async (name: string) => { await new Promise((r) => setTimeout(r, 500)); await app.screenshot(`shots/out/h-${name}-${size}-${scheme}.png`).catch((e: unknown) => { if (!String(e).includes("real platform")) throw e; }); };
      await press(app, "id:ideas-open");
      await shot("0-list");
      await press(app, "id:idea-idea_a");
      await app.waitFor("id:idea-text");
      await app.waitFor("id:idea-comments");
      await shot("1-page");
      await press(app, "id:idea-comment");
      await app.waitFor("id:comment-hint");
      await shot("2-pick");
      await app.press("text:Each cost says who paid and who it was for");
      await app.waitFor("id:comment-picked");
      await shot("3-picked");
      await press(app, "id:comment-on");
      await app.type("id:comment-text", "Can it be split unevenly?");
      await shot("4-write");
      await app.press("id:comment-send");
      await app.waitFor("id:comment-idc_5");
      await shot("5-said");
      await app.scroll("id:idea-comments", 480); await shot("6-cards");
      await press(app, "id:change-accept-idc_3");
      await says(app, "one reminder");
      await shot("7-accepted");
    });
test("a mouse selects words on the page", async () => {
  const stub = hub(said, TRIP);
  const app = await open("../App.tsx", { storage: { "sm.hub": HUB, "sm.session": stub.session, "laelaps.setup": "skipped" }, network: stub.network, ...box.desktop } as never);
  await press(app, "id:ideas-open"); await press(app, "id:idea-idea_a"); await app.waitFor("id:idea-comments");
  let why = ""; try { await (app as any).drag("text:Each cost says who paid and who it was for", { x: 60, y: 40 }); } catch (e) { why = String(e); }
  await new Promise((r) => setTimeout(r, 600)); await app.screenshot("shots/out/h-8-selected.png").catch(() => {});
  console.log("DRAG", why, "bar:", app.shows("id:comment-bar"), "on:", app.shows("id:bar-comment-on"), JSON.stringify(app.texts().slice(-40)));
});
