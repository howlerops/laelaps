// Comments and suggested changes on an idea's page (docs/ux/standard.md §7, client-api.md §5.21, IDEA-046)
// against a stub hub that keeps them as the hub does.
import { expect, open, test } from "nsh/test";
import { isNew, readable, stands, threadsOf, type Comment } from "../comments";

const HUB = "https://hub.test";
const ID = `${HUB}/v1/ideas/idea_a`;
const ADA = { id: "u", name: "Ada" };
const BO = { id: "u2", name: "Bo" };
const TEUMI = { ...ADA, agent: "teumi" };
const PAGE = "# Who\n\nFor bakers. They sell **bread** early.\n\n- Ten a month\n- Or free\n";
type Req = { method: string; url: string; body?: string | null };
type App = Awaited<ReturnType<typeof open>>;
type Said = Partial<Comment> & { by?: Comment["by"] };

const hub = (first: Said[] = [], body = PAGE, role = "owner") => {
  const page = { id: "idea_a", title: "Inbox", body, version: 1, by: ADA as Record<string, unknown> };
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
      if (refuse) return refuse;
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
  const app = await open("./CommentsAlone.tsx", { platform: "macos", network: at.network, ...sizes.wide });
  await app.waitFor("id:idea-text");
  return app;
};

/** `--target tui`: in a terminal a mouse on words that can be selected selects them and presses no link, and
 * words that stand there more than once are picked by a press and not by a selection. */
const inTerminal = async (app: App) => {
  const shot = await app.screenshot().catch(() => null);
  return shot?.[0] === 0x7b && JSON.parse(new TextDecoder().decode(shot)).format === "nsh-tui-cells";
};

for (const size of ["wide", "phone"] as const) {
  test(`${size}: a comment on a paragraph, an answer, done and deleted`, async () => {
    const at = hub();
    const app = await start(at, size);
    expect(app.shows("id:idea-comments")).toBe(false);
    await press(app, "id:idea-comment");
    await app.waitFor("id:comment-hint");
    await app.press("id:idea-text >> text:For bakers. They sell bread early.");
    await app.waitFor("id:comment-picked");
    await press(app, "id:comment-on");
    await app.waitFor("id:comment-text");
    await app.type("id:comment-text", "Cake too?");
    await app.press("id:comment-send");
    await app.waitFor("id:comment-idc_1");
    expect(at.all[0]).toMatchObject({ quote: "For bakers. They sell **bread** early.", before: "# Who\n\n", words: "Cake too?", change: null });
    expect(app.shows("id:comment-bar")).toBe(false);
    await says(app, "Comments · 1");

    await press(app, "id:comment-answer-idc_1");
    await app.type("id:answer-text-idc_1", "Later.");
    await app.press("id:answer-send-idc_1");
    await says(app, "Later.");
    expect(at.all[1]).toMatchObject({ on: "idc_1", words: "Later." });

    await press(app, "id:comment-done-idc_1");
    await press(app, "id:comments-settled");
    await says(app, "Done, by you");
    if (app.shows("id:comment-more-idc_1")) await app.press("id:comment-more-idc_1");
    await press(app, "id:comment-delete-idc_1");
    await press(app, "id:idea-dialog-yes");
    await app.waitUntil(() => at.all.length === 0 && !app.shows("id:idea-comments"));
  });

  test(`${size}: a suggested change is accepted, and another one declined`, async () => {
    const at = hub([
      { quote: "They sell **bread** early.", before: "For bakers. ", after: "\n\n- Ten a month", change: "They sell **bread and cake** early.", words: "They said so.", by: TEUMI },
      { quote: "Ten a month", before: "early.\n\n- ", after: "\n- Or free\n", change: "Twelve a month", by: BO },
    ]);
    const app = await start(at, size);
    await app.waitFor("id:change-idc_1");
    await says(app, "Suggested by Teumi, for you");
    await says(app, "They said so.");
    expect(at.page.version).toBe(1);
    await app.press("id:change-accept-idc_1");
    await says(app, "accepted Teumi's change");
    expect(at.page.body).toContain("They sell **bread and cake** early.");
    await press(app, "id:change-decline-idc_2");
    await app.waitUntil(() => at.all[1]!.state === "declined");
    expect(at.page.body).toContain("Ten a month");
    await says(app, "Settled (2)");
  });
}

test("words that are selected are commented on, where they are", async () => {
  // The same words on every line, so that only the place tells which ones were meant.
  const body = "Ten bakers\n\n1. Ten bakers\n2. Ten **bakers**\n3. Ten bakers\n\nTen bakers\n";
  for (const line of [0, 1, 2, 3]) {
    const at = hub([], body);
    const app = await onMac(at);
    if (await inTerminal(app)) return;
    // The mouse goes from the middle of a line to the next one.
    await app.drag(`id:idea-text >> text:Ten bakers >> nth=${line}`, { x: 0, y: 30 });
    await app.waitFor("id:comment-picked");
    await press(app, "id:comment-on");
    await app.type("id:comment-text", "Fewer.");
    await app.press("id:comment-send");
    await app.waitFor("id:comment-idc_1");
    const said = at.all[0]!;
    const found = body.indexOf(said.before + said.quote + said.after) + said.before.length;
    expect([line, body.slice(0, found).split("Ten").length - 2]).toEqual([line, line]);
  }
});

test("the bar goes with the selection, and a press on it still counts", async () => {
  const at = hub();
  const app = await onMac(at);
  await app.drag("id:idea-text >> text:Ten a month", { x: 0, y: 30 });
  await press(app, "id:comment-ask");
  await app.waitUntil(() => (app.value("id:ask-text") ?? "").startsWith("About “"));
  await app.waitUntil(() => !app.shows("id:comment-bar"));
  await app.drag("id:idea-text >> text:Ten a month", { x: 0, y: 30 });
  await app.waitFor("id:comment-picked");
  // A press on a button keeps the words picked; one on the words lets go of them. Not right away: it would
  // count as the second of a double press, which picks a word.
  await new Promise((done) => setTimeout(done, 1000));
  await app.drag("id:idea-text >> text:Ten a month", { x: 1, y: 0 });
  await app.waitUntil(() => !app.shows("id:comment-bar"));
});

test("a press on words with a comment opens it there", async () => {
  const at = hub([{ quote: "Or free", before: "- Ten a month\n- ", words: "Never!", by: BO }]);
  const app = await start(at, "phone");
  await app.waitFor("id:comment-idc_1");
  if (await inTerminal(app)) return;
  await app.press("id:idea-text >> text:Or free");
  await app.waitFor("id:bar-comment-idc_1");
  expect(app.shows("id:ask-open")).toBe(false);
  await app.press("id:comment-close");
  await app.waitFor("id:ask-open");
});

test("several comments go to Teumi as one question, and only on a press", async () => {
  const now = Date.now();
  const at = hub([
    { words: "Who pays?", by: BO },
    { words: "Which days?" },
    { words: "Teumi has this one", asked: { by: ADA, at_ms: now } },
    { words: "Which colour?", by: TEUMI },
    { quote: "Or free", change: "Or not", by: BO },
  ]);
  const app = await start(at);
  await says(app, "Send 2 comments to Teumi");
  await says(app, "for the others' comments too");
  expect(at.asked).toEqual([]);
  await press(app, "id:comments-pick");
  await app.press("id:comment-goes-idc_1");
  await says(app, "Send 1 comment to Teumi");
  await app.press("id:comment-goes-idc_3");
  await app.press("id:comments-send");
  await app.waitUntil(() => at.asked.length === 1);
  expect(at.asked[0]).toMatchObject({ text: "Go through these 2 comments", comments: ["idc_2", "idc_3"] });
});

test("Teumi looks the page over, and drafts a change", async () => {
  const at = hub();
  const app = await start(at);
  await press(app, "id:idea-comment");
  await press(app, "id:comment-look");
  await app.waitUntil(() => at.asked.length === 1);
  expect(at.asked[0]).toMatchObject({ text: "Look it over", draft: "comments" });
  await press(app, "id:idea-comment");
  await app.press("id:idea-text >> text:Ten a month");
  await press(app, "id:comment-change");
  await press(app, "id:change-draft");
  await app.waitUntil(() => at.asked.length === 2);
  expect(at.asked[1]).toMatchObject({ text: "Suggest better words for the part I picked", draft: "change", quote: "Ten a month" });
});

test("a change to words that are gone is not put on the page by guess", async () => {
  const at = hub([{ quote: "Twelve a month", change: "Ten", by: BO }, { quote: "Eleven", words: "Why?", by: BO }]);
  const app = await start(at);
  await app.waitFor("id:change-moved-idc_1");
  await app.waitFor("id:comment-moved-idc_2");
  expect(app.shows("id:change-accept-idc_1")).toBe(false);
  await app.press("id:change-refit-idc_1");
  await app.waitUntil(() => at.asked.length === 1);
  // Somebody else's words go along as what they are, and not as what I ask.
  expect(at.asked[0]).toMatchObject({ comments: ["idc_1"] });
  expect(at.asked[0]!.text).not.toContain("Twelve");
});

test("a change that the hub puts nowhere goes to Teumi instead", async () => {
  const at = hub([{ quote: "Ten a month", before: "- ", after: "\n- Or free\n", change: "Twelve a month", by: BO }]);
  const app = await start(at);
  at.refuses({ status: 409, body: { error: "words_changed", message: "no" } });
  await press(app, "id:change-accept-idc_1");
  await app.waitFor("id:change-refit-idc_1");
  expect(app.shows("id:change-accept-idc_1")).toBe(false);
  expect(at.page.body).toBe(PAGE);
});

test("what is written on while an answer is on its way stays", async () => {
  const at = hub([{ words: "Who pays?", by: BO }]);
  const post = at.network[`POST ${ID}/comments` as never] as (r: Req) => object;
  Object.assign(at.network, { [`POST ${ID}/comments`]: (r: Req) => ({ ...post(r), delay: 1500 }) });
  const app = await start(at);
  await press(app, "id:comment-answer-idc_1");
  await app.type("id:answer-text-idc_1", "We do.");
  await app.press("id:answer-send-idc_1");
  await app.type("id:answer-text-idc_1", " All of us.");
  await app.waitUntil(() => at.all.length === 2 && app.value("id:answer-text-idc_1") === "All of us.");
  expect(at.all[1]!.words).toBe("We do.");
});

test("what somebody wrote stays in the box when it didn't go", async () => {
  const at = hub();
  at.refuses({ status: 503, body: { error: "down", message: "down" } });
  const app = await start(at);
  await press(app, "id:idea-comment");
  await press(app, "id:comment-whole");
  await app.type("id:comment-text", "Too long.");
  await app.press("id:comment-send");
  await app.waitFor("id:comment-note");
  expect(app.value("id:comment-text")).toBe("Too long.");
  at.refuses(null);
  await app.press("id:comment-send");
  await app.waitFor("id:comment-idc_1");
  expect(at.all[0]).toMatchObject({ quote: "", words: "Too long." });
});

test("who may only look reads the comments and presses nothing", async () => {
  const at = hub([{ words: "Who pays?", by: BO }, { quote: "Or free", change: "Or not", by: BO }], PAGE, "viewer");
  const app = await start(at);
  await app.waitFor("id:change-idc_2");
  for (const id of ["idea-comment", "comments-send", "comment-answer-idc_1", "comment-done-idc_1", "change-accept-idc_2"]) expect([id, app.shows(`id:${id}`)]).toEqual([id, false]);
});

test("what reads the same somewhere else is not taken for the words that were meant", async () => {
  const at = hub([{ quote: "yes", before: "- Price: ", after: "\n- Ship: yes\n", change: "no", by: BO }], "- Price: maybe\n- Ship: yes\n");
  const app = await start(at);
  await app.waitFor("id:change-moved-idc_1");
  expect(app.shows("id:change-accept-idc_1")).toBe(false);
});

test("the Send key goes to the box that has the focus, and an answer outlives its comment", async () => {
  const at = hub([{ words: "Who pays?", by: BO }, { words: "When?", by: BO }]);
  const app = await start(at);
  await press(app, "id:comment-answer-idc_1");
  await app.type("id:answer-text-idc_1", "We do");
  await press(app, "id:idea-write");
  await app.type("id:idea-text-edit", " More.");
  await app.keyboard.press("mod+enter");
  await app.waitUntil(() => at.page.version === 2);
  expect(at.all.length).toBe(2);
  // Somebody settles it meanwhile, and then deletes it: the words are still here.
  Object.assign(at.all[0]!, { state: "done", settled: { by: BO, at_ms: 1 } });
  await says(app, "Done, by Bo");
  expect(app.value("id:answer-text-idc_1")).toBe("We do");
  at.all.splice(0, 1);
  await app.waitFor("id:answer-stranded", { timeout: 10000 });
  await says(app, "We do");
  await app.press("id:answer-comment-on");
  await app.waitFor("id:comment-text");
  expect(app.value("id:comment-text")).toBe("We do");
  await app.type("id:comment-text", ".");
  await app.keyboard.press("mod+enter");
  await app.waitUntil(() => at.all.some((c) => c.words === "We do." && !c.on));
  expect(app.shows("id:answer-stranded")).toBe(false);
});

const one = (said: Said): Comment => ({ id: "a", on: null, quote: "", before: "", after: "", words: "", change: null, state: "open", settled: null, asked: null, by: BO, created_at_ms: 1, ...said });
test("what Teumi hasn't heard of is new", () => {
  const sent = { by: ADA, at_ms: 5 };
  const news = (all: Comment[]) => isNew(threadsOf(all)[0]!);
  expect(news([one({})])).toBe(true);
  expect(news([one({ asked: sent })])).toBe(false);
  expect(news([one({ asked: sent }), one({ id: "b", on: "a", created_at_ms: 9 })])).toBe(true);
  expect(news([one({ asked: sent }), one({ id: "b", on: "a", created_at_ms: 9, by: TEUMI })])).toBe(false);
  expect(news([one({ by: TEUMI })])).toBe(false);
  expect(stands(PAGE, one({ quote: "gone" }))).toBe(false);
  expect(readable("## Who\n- **bread** and [cake](https://a.b)")).toBe("Who bread and cake");
});
