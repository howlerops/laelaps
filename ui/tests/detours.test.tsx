// Detours (docs/ux/standard.md §7, client-api.md §5.21, IDEA-037) against a stub hub that keeps two or
// more ideas: one is started from the page and from a thought, any part of it is brought back, and it can
// be left, swapped with the main idea or made one of its own.
import { expect, open, test } from "nsh/test";
import { ideaOfLink, partsOf, titleFrom } from "../detours";

const HUB = "https://hub.test";
const ADA = { id: "u", name: "Ada" };
const SESSION = JSON.stringify({ token: "t", user: { id: "u", display_name: "Ada" }, org: { id: "o", name: "Lab" }, role: "owner" });
type Req = { method: string; url: string; body?: string | null };
type App = Awaited<ReturnType<typeof open>>;
type Page = { id: string; title: string; body: string; version: number };
type Link = { id: string; of: string; thought: string | null; state: string };

const hub = (body = "Sell it.") => {
  const pages: Record<string, Page> = { idea_a: { id: "idea_a", title: "Inbox", body, version: 1 } };
  const links: Link[] = [];
  const thoughts = [{ id: "ih_1", talk_id: "it_1", talk_title: "A call", words: "It should cost less.", start: 0, end: 1, said: null, by: ADA, created_at_ms: 1 }];
  let fail = false;
  let delay = 0;
  const idea = (p: Page) => ({ ...p, version_id: `iv_${p.id}_${p.version}`, by: ADA, created_at_ms: 1, updated_at_ms: 1 });
  const end = (l: Link, id: string) => ({ id, title: pages[id]!.title, thought: l.thought, state: l.state, changed: l.state === "open" ? null : { by: ADA, at_ms: 1 }, by: ADA, created_at_ms: 1, updated_at_ms: 1 });
  const detours = (id: string) => ({ of: links.filter((l) => l.id === id).map((l) => end(l, l.of))[0] ?? null, detours: links.filter((l) => l.of === id).map((l) => end(l, l.id)) });
  const read = (r: Req) => JSON.parse(r.body ?? "{}");
  const network: Record<string, unknown> = {
    [`GET ${HUB}/v1/machines`]: { body: { machines: [] } },
    [`GET ${HUB}/v1/threads`]: { body: { threads: [] } },
    [`GET ${HUB}/v1/workspaces`]: { body: { workspaces: [] } },
    [`GET ${HUB}/v1/github/repos`]: { body: { accounts: [], installations: [], repos: [], install_url: null, master_key: true, truncated: false } },
    [`GET ${HUB}/v1/auth/options`]: { body: { email: true, github: false } },
    [`GET ${HUB}/v1/ideas`]: () => ({ body: { ideas: Object.values(pages).filter((p) => !links.some((l) => l.id === p.id && l.state !== "own")).map((p) => ({ ...idea(p), body: undefined })), next: null } }),
  };
  for (const id of ["idea_a", "idea_b"]) {
    const there = (answer: () => unknown) => () => (pages[id] ? { body: answer() } : { status: 404, body: { error: "not_found", message: "no" } });
    network[`GET ${HUB}/v1/ideas/${id}`] = there(() => idea(pages[id]!));
    network[`GET ${HUB}/v1/ideas/${id}/detours`] = there(() => detours(id));
    network[`GET ${HUB}/v1/ideas/${id}/thoughts`] = { body: { thoughts: id === "idea_a" ? thoughts : [] } };
    network[`GET ${HUB}/v1/ideas/${id}/talks`] = { body: { talks: [] } };
    network[`GET ${HUB}/v1/ideas/${id}/sketches`] = { body: { sketches: [] } };
    network[`GET ${HUB}/v1/ideas/${id}/files`] = { body: { files: [], deleted: [], arriving: [], reader: false } };
    network[`POST ${HUB}/v1/ideas/${id}/live-ticket`] = { status: 404, body: { error: "not_found", message: "no" } };
    network[`GET ${HUB}/v1/ideas/${id}/ask`] = { body: { thread_id: null, computer: null, computers: [] } };
    network[`POST ${HUB}/v1/ideas/${id}/versions`] = (r: Req) => {
      Object.assign(pages[id]!, { title: read(r).title, body: read(r).body, version: pages[id]!.version + 1 });
      return { body: idea(pages[id]!) };
    };
    network[`POST ${HUB}/v1/ideas/${id}/detours`] = (r: Req) => {
      const { title, body: words, thought } = read(r);
      pages.idea_b = { id: "idea_b", title, body: words, version: 1 };
      links.push({ id: "idea_b", of: id, thought: thought ? thoughts.find((t) => t.id === thought)!.words : null, state: "open" });
      return { status: 201, body: idea(pages.idea_b), ...(delay ? { delay } : {}) };
    };
    network[`POST ${HUB}/v1/ideas/${id}/detour`] = (r: Req) => {
      const link = links.find((l) => l.id === id)!;
      const { state } = read(r);
      if (state === "main") Object.assign(link, { id: link.of, of: id, thought: null, state: "open" });
      else link.state = state;
      return { body: detours(id) };
    };
    network[`POST ${HUB}/v1/ideas/${id}/detour/back`] = (r: Req) => {
      if (fail) return { status: 500, body: { error: "down", message: "down" } };
      const link = links.find((l) => l.id === id)!;
      const to = pages[link.of]!;
      Object.assign(to, { body: `${to.body}\n\n${read(r).words}\n\n[From a side thought: ${pages[id]!.title}](#${id})\n`, version: to.version + 1 });
      link.state = "back";
      return { body: idea(to) };
    };
  }
  return { network: network as never, pages, links, fails: (is: boolean) => (fail = is), slow: (ms: number) => (delay = ms) };
};

const sizes = { wide: { width: 1440, height: 900 }, phone: { width: 390, height: 844 } };
const press = async (app: App, id: string) => {
  await app.waitFor(id);
  await app.press(id);
};
const says = (app: App, words: string) => app.waitUntil(() => app.texts().some((t) => t.includes(words)));
const start = async (at: ReturnType<typeof hub>, size: keyof typeof sizes = "wide") => {
  const app = await open("../App.tsx", { storage: { "sm.hub": HUB, "sm.session": SESSION }, network: at.network, ...sizes[size] });
  await press(app, "id:ideas-open");
  await press(app, "id:idea-idea_a");
  await app.waitFor("id:idea-add");
  return app;
};
const begin = async (app: App, title: string) => {
  await press(app, "id:idea-add");
  await press(app, "id:detour-start");
  await app.waitFor("id:detour-title");
  await app.type("id:detour-title", title);
  await app.press("id:detour-go");
  await app.waitFor("id:idea-page-idea_b");
  // It opens on the conversation, as any started idea; its page is one press away.
  await app.waitFor("id:ask-panel");
  await app.press(app.shows("id:idea-page-show") ? "id:idea-page-show" : "id:ask-page");
  await press(app, "id:idea-write");
};

for (const size of ["wide", "phone"] as const) {
  test(`${size}: a detour is started, and one part of it is brought back`, async () => {
    const at = hub();
    const app = await start(at, size);
    await begin(app, "Prices");
    // Its page begins with those words, and says where it went off from.
    await app.waitFor("id:idea-writer");
    await app.type("id:idea-text-edit", "\n\nTen a month.\n\nOr free.\n\n- one\n- two");
    await app.waitFor("id:went-off");
    await app.press("id:detour-back");
    await says(app, "Save what you are writing first.");
    await app.press("id:idea-save");
    await app.waitFor("id:idea-text");
    await app.press("id:detour-back");
    await app.waitFor("id:bring-back");
    await says(app, "Bring it all back");
    await app.press("id:part-0");
    await says(app, "Bring back 3 parts");
    await app.press("id:part-all");
    await says(app, "Bring it all back");
    await app.press("id:part-all");
    await says(app, "Bring back 0 parts");
    await app.press("id:part-2");
    // On a phone what was just said about the save is over the button for a moment.
    await app.waitUntil(() => !app.texts().includes("Saved"));
    await app.press("id:bring-back-go");
    // Back on the page it went off from, with a link.
    await app.waitFor("id:idea-page-idea_a");
    await says(app, "Or free.");
    expect(at.pages.idea_a!.body).toBe("Sell it.\n\nOr free.\n\n[From a side thought: Prices](#idea_b)\n");
    expect(at.pages.idea_b!.body).toBe("Prices\n\nTen a month.\n\nOr free.\n\n- one\n- two");
    // It is finished, so it is folded away, and still there.
    await app.waitFor("id:detours-finished");
    expect(app.shows("id:detour-idea_b")).toBe(false);
    await app.press("id:detours-finished");
    await press(app, "id:detour-idea_b");
    await app.waitFor("id:idea-page-idea_b");
    await says(app, "You can bring back more.");
    // Back goes to its idea, not to the list.
    await app.press("id:back");
    await app.waitFor("id:idea-page-idea_a");
  });
}

test("a thought becomes a detour that begins with its words", async () => {
  const at = hub();
  const app = await start(at);
  await press(app, "id:thought-off-ih_1");
  await app.waitFor("id:idea-page-idea_b");
  await says(app, "On “It should cost less.”");
  expect(at.pages.idea_b!.title).toBe("It should cost less.");
  expect(at.pages.idea_b!.body).toBe("> It should cost less.\n");
});

test("a detour is left, taken up again, made the main idea, and made one of its own", async () => {
  const at = hub();
  const app = await start(at);
  await begin(app, "Prices");
  await press(app, "id:idea-cancel");
  await press(app, "id:detour-drop");
  await says(app, "It was left as it is.");
  // Somebody took its words away since.
  Object.assign(at.pages.idea_b!, { body: "", version: 2, version_id: "iv_none" });
  await app.waitFor("id:idea-blank", { timeout: 8000 });
  await app.press("id:detour-back");
  await says(app, "nothing to bring back");
  await app.press("id:detour-reopen");
  await app.waitFor("id:detour-drop");
  await app.press("id:detour-main");
  // The other idea is the detour now, on this page.
  await app.waitFor("id:detour-idea_a");
  expect(app.shows("id:went-off")).toBe(false);
  await app.press("id:detour-idea_a");
  await press(app, "id:detour-own");
  await says(app, "an idea of its own now");
  await says(app, "Linked to Prices");
  await app.press("id:back");
  await app.waitFor("id:idea-idea_a");
  expect(app.shows("id:idea-idea_b")).toBe(true);
});

test("what could not be brought back is still picked, and says why", async () => {
  const at = hub();
  const app = await start(at);
  await press(app, "id:thought-off-ih_1");
  await press(app, "id:detour-back");
  at.fails(true);
  await press(app, "id:bring-back-go");
  await app.waitFor("id:bring-back-note");
  at.fails(false);
  await app.press("id:bring-back-go");
  await app.waitFor("id:idea-page-idea_a");
});

test("somebody else swaps the two while parts are picked: the page is there again, and says so", async () => {
  const at = hub();
  const app = await start(at);
  await press(app, "id:thought-off-ih_1");
  await press(app, "id:detour-back");
  await app.waitFor("id:bring-back");
  Object.assign(at.links[0]!, { id: "idea_a", of: "idea_b", thought: null });
  await app.waitUntil(() => !app.shows("id:bring-back"), { timeout: 9000 });
  await says(app, "This isn't a side thought any more.");
});

test("leaving while a detour is being made does not pull anybody back", async () => {
  const at = hub();
  const app = await start(at);
  at.slow(400);
  await app.press("id:thought-off-ih_1");
  await app.press("id:back");
  await app.waitFor("id:ideas-page");
  await app.waitUntil(() => !!at.pages.idea_b);
  await says(app, "Inbox");
  expect(app.shows("id:ideas-page")).toBe(true);
});

test("a page's parts are its paragraphs, with a list and a code block whole", () => {
  expect(partsOf("# One\n\nTwo\nmore\n\n\n- a\n- b\n\n```\nx\n\ny\n```\nend\n")).toEqual(["# One", "Two\nmore", "- a\n- b", "```\nx\n\ny\n```\nend"]);
  expect(partsOf(" \n\n")).toEqual([]);
  expect(partsOf("1. one\n\n   ```\n   a\n\n   b\n   ```\n\n   more\n\n2. two\n\nend")).toEqual(["1. one\n\n   ```\n   a\n\n   b\n   ```\n\n   more", "2. two", "end"]);
  expect(partsOf("Intro\n\n> ```\n> a\n> ```\n\nTwo\n\nend")).toEqual(["Intro", "> ```\n> a\n> ```", "Two", "end"]);
  expect(partsOf("> ```\n> a\n\nTwo")).toEqual(["> ```\n> a", "Two"]);
  expect(partsOf("```\n> ```\n\na\n```\n\nTwo")).toEqual(["```\n> ```\n\na\n```", "Two"]);
  expect(partsOf("Say ```x``` here\n\nb")).toEqual(["Say ```x``` here", "b"]);
  expect(partsOf("~~~~\na\n~~~\n\nb")).toEqual(["~~~~\na\n~~~\n\nb"]);
});

test("a title is the first words, and only a link to an idea goes to one", () => {
  expect(titleFrom("  It should\ncost less. ")).toBe("It should cost less.");
  expect(titleFrom("word ".repeat(30))).toBe(`${"word ".repeat(12).trim()}…`);
  expect(titleFrom("x".repeat(70))).toBe(`${"x".repeat(60)}…`);
  expect(ideaOfLink("#idea_0a")).toBe("idea_0a");
  for (const other of ["#sentence-1", "https://a.test/#idea_1", "#idea_1/../x", ""]) expect(ideaOfLink(other)).toBe("");
});
