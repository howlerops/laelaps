// The ideas screens (docs/ux/standard.md §7, client-api.md §5.21) against a stub hub that keeps ideas:
// started, written, saved, a talk pasted, wordings read and deleted, on a wide window and on a phone;
// two people on one idea lose nothing, and neither does a page that is closed half written.
import { expect, open, test } from "nsh/test";

const HUB = "https://hub.test";
const ADA = { id: "u", name: "Ada" };
const BO = { id: "u2", name: "Bo" };
const SESSION = JSON.stringify({ token: "t", user: { id: "u", display_name: "Ada" }, org: { id: "o", name: "Lab" }, role: "owner" });

type Req = { method: string; url: string; body?: string | null; headers?: Record<string, string> };
type Stub = { status?: number; body?: unknown };
type App = Awaited<ReturnType<typeof open>>;
type Wording = { id: string; number: number | null; title: string; body?: string; by: typeof ADA; created_at_ms: number; deleted: unknown };

/** One idea, id_1, kept the way the hub keeps it. `other` saves as somebody else. */
const hub = (start: { title: string; body: string } | null) => {
  let clock = 1_000;
  const wordings: Wording[] = [];
  const talks: { id: string; title: string; body: string; chars: number; by: typeof ADA; created_at_ms: number }[] = [];
  const thoughts: { id: string; talk_id: string; talk_title: string; words: string; by: typeof ADA; created_at_ms: number }[] = [];
  const sketches: { id: string; title: string; version: number; by: object; updated_at_ms: number; link: object | null; versions: object[] }[] = [];
  let links = 0;
  let opens = 0;
  let exists = false;
  let down = false;
  const add = (by: typeof ADA, title: string, body: string, second = false) => {
    const number = second ? null : wordings.filter((w) => w.number !== null).length + 1;
    const made: Wording = { id: `iv_${wordings.length + 1}`, number, title, body, by, created_at_ms: ++clock, deleted: null };
    wordings.push(made);
    return made;
  };
  const newest = () => wordings.filter((w) => w.number !== null).at(-1)!;
  const now = () => {
    const w = newest();
    return { id: "id_1", title: w.title, body: w.body, version: w.number, version_id: w.id, by: w.by, created_at_ms: 1, updated_at_ms: w.created_at_ms };
  };
  if (start) {
    exists = true;
    add(ADA, start.title, start.body);
  }
  const answer = (found: () => Stub) => () => (down ? { status: 503, body: { error: "down", message: "down" } } : exists ? found() : { status: 404, body: { error: "idea_not_found", message: "no" } });
  const read = (r: Req) => JSON.parse(r.body ?? "{}");
  const network: Record<string, Stub | ((r: Req) => Stub)> = {
    [`GET ${HUB}/v1/machines`]: { body: { machines: [] } },
    [`GET ${HUB}/v1/threads`]: { body: { threads: [] } },
    [`GET ${HUB}/v1/workspaces`]: { body: { workspaces: [] } },
    [`GET ${HUB}/v1/github/repos`]: { body: { accounts: [], installations: [], repos: [], install_url: null, master_key: true, truncated: false } },
    [`GET ${HUB}/v1/auth/options`]: { body: { email: true, github: false } },
    [`GET ${HUB}/v1/ideas`]: () => ({ body: { ideas: exists ? [{ ...now(), body: undefined }] : [], next: null } }),
    [`POST ${HUB}/v1/ideas`]: (r) => {
      exists = true;
      add(ADA, read(r).title, read(r).body);
      return { status: 201, body: now() };
    },
    [`GET ${HUB}/v1/ideas/id_1`]: answer(() => ({ body: now() })),
    [`DELETE ${HUB}/v1/ideas/id_1`]: answer(() => {
      exists = false;
      return { status: 204 };
    }),
    [`GET ${HUB}/v1/ideas/id_1/versions`]: answer(() => ({ body: { versions: [...wordings].reverse().map((w) => ({ ...w, body: undefined })), next: null } })),
    [`POST ${HUB}/v1/ideas/id_1/versions`]: (r) =>
      answer(() => {
        const { base, title, body } = read(r);
        const second = base !== newest().number;
        const made = add(ADA, title, body, second);
        return second ? { status: 409, body: { error: "conflict", message: "second", idea: now(), kept: { ...made, body: undefined } } } : { body: now() };
      })(),
    // No room here that several write in: one person writes at a time.
    [`POST ${HUB}/v1/ideas/id_1/live-ticket`]: { status: 404, body: { error: "not_found", message: "no" } },
    [`GET ${HUB}/v1/ideas/id_1/ask`]: answer(() => ({ body: { thread_id: null, computer: null, computers: [] } })),
    [`GET ${HUB}/v1/ideas/id_1/thoughts`]: answer(() => ({ body: { thoughts } })),
    [`GET ${HUB}/v1/ideas/id_1/sketches`]: answer(() => ({ body: { sketches } })),
    [`DELETE ${HUB}/v1/ideas/id_1/sketches/ids_1`]: answer(() => {
      sketches.length = 0;
      return { body: {} };
    }),
    [`POST ${HUB}/v1/ideas/id_1/sketches/ids_1/open`]: (r) =>
      answer(() => {
        const version = read(r).version;
        opens += 1;
        return { body: { url: `https://sketch.test/open/${opens}${version ? `/${version}` : ""}` } };
      })(),
    ...Object.fromEntries(
      [true, false].map((on) => [
        `${on ? "POST" : "DELETE"} ${HUB}/v1/ideas/id_1/sketches/ids_1/link`,
        (r: Parameters<typeof read>[0]) =>
          answer(() => {
            const was = sketches[0]!.link;
            links += on && !was ? 1 : 0;
            sketches[0]!.link = on ? { ...(was ?? { url: `https://sketch.test/${links}`, by: ADA, at_ms: ++clock }), version: read(r).version } : null;
            return { body: sketches[0] };
          })(),
      ]),
    ),
    [`GET ${HUB}/v1/ideas/id_1/talks`]: answer(() => ({ body: { talks: [...talks].reverse().map((t) => ({ ...t, body: undefined })) } })),
    [`POST ${HUB}/v1/ideas/id_1/talks`]: (r) =>
      answer(() => {
        const { title, body } = read(r);
        const made = { id: `it_${talks.length + 1}`, title, body, chars: body.length, by: ADA, created_at_ms: ++clock };
        talks.push(made);
        return { status: 201, body: { ...made, body: undefined } };
      })(),
  };
  network[`DELETE ${HUB}/v1/ideas/id_1/talks/it_1/thoughts`] = answer(() => {
    thoughts.length = 0;
    return { body: {} };
  });
  for (const n of [1, 2, 3, 4]) {
    network[`DELETE ${HUB}/v1/ideas/id_1/thoughts/ih_${n}`] = answer(() => {
      thoughts.splice(thoughts.findIndex((t) => t.id === `ih_${n}`), 1);
      return { body: {} };
    });
    const one = () => wordings.find((w) => w.id === `iv_${n}`)!;
    network[`GET ${HUB}/v1/ideas/id_1/versions/iv_${n}`] = answer(() => ({ body: one() }));
    network[`DELETE ${HUB}/v1/ideas/id_1/versions/iv_${n}`] = answer(() => {
      Object.assign(one(), { title: "", body: undefined, deleted: { by: ADA, at_ms: clock } });
      return { body: one() };
    });
    network[`GET ${HUB}/v1/ideas/id_1/talks/it_${n}`] = answer(() => ({ body: talks.find((t) => t.id === `it_${n}`) }));
    network[`DELETE ${HUB}/v1/ideas/id_1/talks/it_${n}`] = answer(() => {
      talks.splice(talks.findIndex((t) => t.id === `it_${n}`), 1);
      return { status: 204 };
    });
  }
  return { network: network as Record<string, Stub>, wordings, talks, thoughts, sketches, other: (title: string, body: string) => add(BO, title, body), down: (is: boolean) => (down = is) };
};

const storage = { "sm.hub": HUB, "sm.session": SESSION };
const sizes = { wide: { width: 1440, height: 900 }, phone: { width: 390, height: 844 } };
const start = (network: Record<string, Stub>, size: keyof typeof sizes = "wide", kept: Record<string, string> = {}) => open("../App.tsx", { storage: { ...storage, ...kept }, network, ...sizes[size] });
const toIdea = async (app: App) => {
  await pressWhenThere(app, "id:ideas-open");
  await pressWhenThere(app, "id:idea-id_1");
  await app.waitFor("id:idea-page-id_1");
};
/** Presses what comes up once the hub has answered. */
const pressWhenThere = async (app: App, id: string) => {
  await app.waitFor(id);
  await app.press(id);
};
/** The same for a button that is off while what was pressed before it is still at work. */
const pressOnceFree = async (app: App, id: string) => {
  await app.waitFor(id);
  for (const end = Date.now() + 10000; ; await new Promise((resolve) => setTimeout(resolve, 20))) {
    try {
      return await app.press(id);
    } catch (error) {
      // A note at the foot of a phone lies over what is under it until it goes away by itself.
      if (!/is disabled|is covered/.test(String(error)) || Date.now() > end) throw error;
    }
  }
};
/** From the page's one Add button. */
const addTo = async (app: App, id: string) => {
  await app.waitFor("id:idea-add");
  await app.press("id:idea-add");
  await app.waitFor(id);
  await app.press(id);
};
const MAC = { id: "mc_1", name: "macbook", presence: "online" };
const says = (app: App, words: string) => app.waitUntil(() => app.texts().some((t) => t.includes(words)));
const draftOf = (app: App, place = "") => JSON.parse(app.storage()[`laelaps.idea.page.u.id_1${place}`] ?? "null");

for (const size of ["wide", "phone"] as const) {
  test(`${size}: an idea is started, its page written by hand and saved, and a talk is pasted in`, async () => {
    const at = hub(null);
    const app = await start(at.network, size);
    await pressWhenThere(app, "id:ideas-open");
    await app.waitFor("id:ideas-empty");
    const words = "A quieter inbox.";
    await app.type("id:idea-new", words);
    await app.press("id:idea-start");
    // Its page keeps every word, under a title of the first ones; writing it by hand is one press away.
    await app.waitFor("id:ask-panel");
    expect([at.wordings[0]!.title, at.wordings[0]!.body]).toEqual([words, words]);
    await app.press(size === "wide" ? "id:idea-page-show" : "id:ask-page");
    await pressWhenThere(app, "id:idea-write");
    await app.waitFor("id:idea-writer");
    await app.type("id:idea-text-edit", "\n# Why\nToo many pings.");
    await app.press("id:idea-save");
    await app.waitFor("id:idea-text");
    await says(app, "Too many pings.");
    expect(at.wordings.at(-1)!.body).toBe(`${words}\n# Why\nToo many pings.`);
    expect(draftOf(app)).toBe(null);
    await addTo(app, "id:talk-paste");
    await app.type("id:talk-text", "Keith: what if it only rang once?\nJason: *once* a day.");
    await app.press("id:talk-add");
    // A talk reads as it was said: no word of it is taken for markup.
    await app.waitFor("id:talk-words");
    await says(app, "Jason: *once* a day.");
    expect(at.talks[0]!.body).toBe("Keith: what if it only rang once?\nJason: *once* a day.");
    await app.press("id:back");
    await app.waitFor("id:talk-it_1");
  });
}

test("somebody else saved first: both wordings show, and mine goes over theirs only when I say so", async () => {
  const at = hub({ title: "Inbox", body: "One." });
  const app = await start(at.network);
  await toIdea(app);
  await pressWhenThere(app, "id:idea-write");
  await app.type("id:idea-text-edit", " Mine.");
  at.other("Inbox", "Bo's.");
  await app.press("id:idea-save");
  await app.waitFor("id:idea-second");
  await says(app, "Bo saved this first");
  await says(app, "Mine.");
  await says(app, "Bo's.");
  // Mine was kept on the hub already, set aside.
  expect(at.wordings.map((w) => [w.number, w.body])).toEqual([[1, "One."], [2, "Bo's."], [null, "One. Mine."]]);
  await pressWhenThere(app, "id:second-mine");
  await app.waitFor("id:idea-text");
  expect(at.wordings.at(-1)).toMatchObject({ number: 3, body: "One. Mine." });
  expect(at.wordings[1]!.body).toBe("Bo's.");
});

test("picking theirs keeps the page as they left it, and mine among the earlier wordings", async () => {
  const at = hub({ title: "Inbox", body: "One." });
  const app = await start(at.network, "phone");
  await toIdea(app);
  await pressWhenThere(app, "id:idea-write");
  await app.type("id:idea-text-edit", " Mine.");
  at.other("Inbox", "Bo's.");
  await app.press("id:idea-save");
  await pressWhenThere(app, "id:second-theirs");
  await app.waitFor("id:idea-text");
  await says(app, "Bo's.");
  expect(draftOf(app)).toBe(null);
  await app.press("id:idea-more");
  await app.press("id:idea-wordings");
  await pressWhenThere(app, "id:wording-iv_3");
  await says(app, "Mine.");
});

// The room is there and can't be reached: a proxy that lets no WebSocket through, or a line that is down.
const unreached = (at: ReturnType<typeof hub>): Record<string, Stub> => ({ ...at.network, [`POST ${HUB}/v1/ideas/id_1/live-ticket`]: { status: 503, body: { error: "down", message: "down" } } });

test("a room that can't be reached keeps nobody from writing: Done saves, beside what somebody else saved first", async () => {
  const at = hub({ title: "Inbox", body: "One." });
  const app = await start(unreached(at));
  await toIdea(app);
  await pressWhenThere(app, "id:idea-write");
  await app.waitFor("id:idea-text-edit");
  await app.type("id:idea-text-edit", " Mine.");
  await says(app, "The others aren't reached yet.");
  at.other("Inbox", "Bo's. One.");
  await app.press("id:idea-save");
  await app.waitFor("id:idea-write");
  expect(at.wordings.at(-1)!.body).toBe("Bo's. One. Mine.");
  expect(at.wordings.at(-1)!.number).toBe(3);
  expect(app.shows("id:idea-second")).toBe(false);
  await says(app, "Bo's. One. Mine.");
});

test("words that reach neither the room nor the hub stay in the box, and are there when the page is opened again", async () => {
  const at = hub({ title: "Inbox", body: "One." });
  const app = await start(unreached(at));
  await toIdea(app);
  await pressWhenThere(app, "id:idea-write");
  await app.waitFor("id:idea-text-edit");
  await app.type("id:idea-text-edit", " Two.");
  at.down(true);
  await app.press("id:idea-save");
  await says(app, "That didn't go through (503).");
  expect(app.value("id:idea-text-edit")).toBe("One. Two.");
  const left = () => app.storage()["laelaps.idea.live.u.id_1"];
  await app.waitUntil(() => JSON.parse(left() ?? "{}").body === "One. Two.");
  at.down(false);
  const next = await start(unreached(at), "wide", { "laelaps.idea.live.u.id_1": left()! });
  await toIdea(next);
  await says(next, "One. Two.");
  await says(next, "What you wrote stays on this device");
  await pressWhenThere(next, "id:idea-write");
  await pressWhenThere(next, "id:idea-save");
  await next.waitUntil(() => at.wordings.at(-1)!.body === "One. Two.");
});

test("a page closed half written comes back as it was, over the version it began from", async () => {
  const at = hub({ title: "Inbox", body: "One." });
  const app = await start(at.network);
  await toIdea(app);
  await pressWhenThere(app, "id:idea-write");
  await app.type("id:idea-text-edit", " Half a thou");
  await app.waitUntil(() => draftOf(app)?.body === "One. Half a thou");
  const kept = app.storage()["laelaps.idea.page.u.id_1"]!;
  // The other tab, or the next day: Bo has saved since.
  at.other("Inbox", "Bo's.");
  const again = await start(at.network, "wide", { "laelaps.idea.page.u.id_1": kept });
  await toIdea(again);
  await again.waitFor("id:idea-writer");
  await says(again, "It isn't saved yet");
  await again.waitFor("id:idea-newer");
  await again.press("id:idea-save");
  await again.waitFor("id:idea-second");
  expect(at.wordings.map((w) => w.body)).toEqual(["One.", "Bo's.", "One. Half a thou"]);
});

test("two windows on one idea each keep what is typed in them", async () => {
  const at = hub({ title: "Inbox", body: "One." });
  // Another window of the same person's is writing: its words are taken up here, and it goes on.
  const other = { base: 1, title: "Inbox", body: "One. Theirs", window: "win_other", kept_at: 1 };
  const app = await start(at.network, "wide", { "laelaps.idea.page.u.id_1": JSON.stringify(other) });
  await toIdea(app);
  await app.waitFor("id:idea-writer");
  await app.waitUntil(() => draftOf(app).window !== "win_other");
  expect(draftOf(app).body).toBe("One. Theirs");
  // It finds its place taken and keeps its next words in another, which a save here leaves alone.
  const beside = JSON.stringify({ ...other, body: "One. Theirs, and more", kept_at: 2 });
  const both = await start(at.network, "wide", { "laelaps.idea.page.u.id_1": app.storage()["laelaps.idea.page.u.id_1"]!, "laelaps.idea.page.u.id_1.1": beside });
  await toIdea(both);
  await both.waitFor("id:idea-writer");
  await both.waitUntil(() => draftOf(both, ".1")?.window !== "win_other" || draftOf(both)?.window !== undefined);
  await both.press("id:idea-save");
  await both.waitFor("id:idea-text");
  await both.waitUntil(() => [draftOf(both), draftOf(both, ".1")].filter(Boolean).length === 1);
});

test("what is typed while a save or a talk is on its way is kept too", async () => {
  const at = hub({ title: "Inbox", body: "One." });
  const slow = { ...at.network } as Record<string, unknown>;
  for (const path of ["versions", "talks"]) {
    const answer = slow[`POST ${HUB}/v1/ideas/id_1/${path}`] as (r: Req) => Stub;
    slow[`POST ${HUB}/v1/ideas/id_1/${path}`] = (r: Req) => ({ ...answer(r), delay: 1000 });
  }
  const app = await start(slow as Record<string, Stub>);
  await toIdea(app);
  await pressWhenThere(app, "id:idea-write");
  await app.type("id:idea-text-edit", " Mine");
  at.other("Inbox", "Bo's.");
  await app.press("id:idea-save");
  await app.type("id:idea-text-edit", ", and later");
  await pressWhenThere(app, "id:second-theirs");
  await app.waitFor("id:idea-text");
  expect(at.wordings.map((w) => w.body)).toEqual(["One.", "Bo's.", "One. Mine", "One. Mine, and later"]);

  await addTo(app, "id:talk-paste");
  await app.waitFor("id:talk-text");
  await app.type("id:talk-text", "Hello.");
  await app.press("id:talk-add");
  await app.type("id:talk-text", " Bye.");
  await says(app, "What you typed since isn't yet.");
  expect(at.talks.map((t) => t.body)).toEqual(["Hello."]);
  expect(app.value("id:talk-text")).toBe("Hello. Bye.");
});

test("a save that doesn't get through keeps the words, and says so", async () => {
  const at = hub({ title: "Inbox", body: "One." });
  const app = await start(at.network);
  await toIdea(app);
  await pressWhenThere(app, "id:idea-write");
  await app.type("id:idea-text-edit", " Two.");
  at.down(true);
  await app.press("id:idea-save");
  await says(app, "Your words are kept on this device.");
  expect(draftOf(app)?.body).toBe("One. Two.");
  at.down(false);
  await app.press("id:idea-save");
  await app.waitFor("id:idea-text");
  expect(at.wordings.at(-1)!.body).toBe("One. Two.");
});

test("a sketch opens for whoever is signed in, and its link is a choice of its own", async () => {
  const at = hub({ title: "Inbox", body: "One." });
  const by = { ...ADA, agent: "teumi" };
  const version = (number: number) => ({ number, title: "The bell", by, created_at_ms: number, url: null });
  at.sketches.push({ id: "ids_1", title: "The bell", version: 2, by, updated_at_ms: 2, link: null, versions: [version(2), version(1)] });
  const app = await start(at.network, "phone");
  await toIdea(app);
  await app.waitFor("id:sketch-open-ids_1");
  await says(app, "Version 2 · by Teumi, for you");
  await says(app, "Only people signed in to this Laelaps can open it.");
  // Each press is an address of its own, and turns nothing on.
  await pressOnceFree(app, "id:sketch-open-ids_1");
  await app.waitUntil(() => app.openedUrls().includes("https://sketch.test/open/1"));
  await app.press("id:sketch-earlier-ids_1");
  await pressOnceFree(app, "id:sketch-open-ids_1-1");
  await app.waitUntil(() => app.openedUrls().includes("https://sketch.test/open/2/1"));
  expect(at.sketches[0]!.link).toBe(null);
  expect(app.shows("id:sketch-copy-ids_1")).toBe(false);
  await pressOnceFree(app, "id:sketch-on-ids_1");
  await pressWhenThere(app, "id:sketch-copy-ids_1");
  await says(app, "Copied");
  await says(app, "Anyone with its link can open version 2");
  // Teumi builds the next one: the link stays as it is, and says so, until somebody puts that on it.
  at.sketches[0]!.version = 3;
  at.sketches[0]!.versions.unshift(version(3));
  await says(app, "Its link still shows version 2. Only people signed in here can open version 3.");
  const shown = () => (at.sketches[0]!.link as { url: string; version: number } | null);
  expect(shown()).toMatchObject({ url: "https://sketch.test/1", version: 2 });
  await pressOnceFree(app, "id:sketch-update-ids_1");
  await says(app, "Anyone with its link can open version 3");
  expect(shown()).toMatchObject({ url: "https://sketch.test/1", version: 3 });
  expect(app.shows("id:sketch-update-ids_1")).toBe(false);
  // And an earlier one again.
  await pressOnceFree(app, "id:sketch-update-ids_1-1");
  await says(app, "Its link still shows version 1.");
  await says(app, "on the link");
  expect(shown()).toMatchObject({ url: "https://sketch.test/1", version: 1 });
  await pressOnceFree(app, "id:sketch-open-ids_1");
  await app.waitUntil(() => app.openedUrls().includes("https://sketch.test/open/3"));
  await pressOnceFree(app, "id:sketch-off-ids_1");
  await app.waitFor("id:sketch-on-ids_1");
  expect(app.shows("id:sketch-copy-ids_1")).toBe(false);
  at.down(true);
  await pressOnceFree(app, "id:sketch-open-ids_1");
  await says(app, "Couldn't open it right now.");
  at.down(false);
  // Deleting it asks first.
  await pressOnceFree(app, "id:sketch-delete-ids_1");
  await app.waitFor("id:idea-dialog");
  expect(at.sketches.length).toBe(1);
  await app.press("id:idea-dialog-yes");
  await app.waitUntil(() => !app.shows("id:sketch-ids_1"));
});

test("deleting asks first: a wording, a talk, then the idea", async () => {
  const at = hub({ title: "Inbox", body: "A secret." });
  at.other("Inbox", "Fine.");
  at.talks.push({ id: "it_1", title: "Call", body: "Hello.", chars: 6, by: BO, created_at_ms: 5 });
  const app = await start(at.network);
  await toIdea(app);
  await app.press("id:idea-more");
  await app.press("id:idea-wordings");
  await pressWhenThere(app, "id:wording-iv_1");
  await pressWhenThere(app, "id:wording-delete");
  await app.press("id:idea-dialog-no");
  expect(at.wordings[0]!.body).toBe("A secret.");
  await pressWhenThere(app, "id:wording-delete");
  await app.press("id:idea-dialog-yes");
  await app.waitFor("id:idea-wordings-page");
  await says(app, "Deleted by you");
  expect(at.wordings[0]!.body).toBe(undefined);
  await app.press("id:back");
  await pressWhenThere(app, "id:talk-it_1");
  await pressWhenThere(app, "id:talk-delete");
  await app.press("id:idea-dialog-yes");
  await app.waitFor("id:idea-body");
  expect(at.talks.length).toBe(0);
  await app.press("id:idea-more");
  await app.press("id:idea-delete");
  await app.press("id:idea-dialog-yes");
  await app.waitFor("id:ideas-empty");
});

test("focused: a thought shows the two ways on, and the rest behind More; Teumi's place says whether it can answer", async () => {
  const at = hub({ title: "Inbox", body: "One." });
  at.talks.push({ id: "it_1", title: "Call", body: "Hello.", chars: 6, by: BO, created_at_ms: 5 });
  for (const n of [1, 2]) at.thoughts.push({ id: `ih_${n}`, talk_id: "it_1", talk_title: "Call", words: `Thought ${n}.`, by: ADA, created_at_ms: 6 });
  const app = await start(at.network, "wide", { "laelaps.view": "focused" });
  await toIdea(app);
  await app.waitFor("id:thought-ask-ih_1");
  await app.waitFor("id:thought-off-ih_1");
  expect(app.shows("id:thought-delete-ih_1")).toBe(false);
  await app.press("id:thought-more-ih_1");
  await app.waitFor("id:thought-open-ih_1");
  await app.waitFor("id:thought-delete-ih_1");
  expect(app.shows("id:thought-delete-ih_2")).toBe(false);
  // Commands still reach what is folded.
  await app.keyboard.press("mod+k");
  await app.waitFor("id:palette");
  await app.type("label:Filter commands", "delete the thought");
  await says(app, "Delete the thought “Thought 2.”");
});

for (const size of ["wide", "phone"] as const) {
  test(`${size}: thoughts show in the words they were said in; one is asked about, one deleted, all cleared`, async () => {
    const at = hub({ title: "Inbox", body: "One." });
    at.talks.push({ id: "it_1", title: "Call", body: "Hello.", chars: 6, by: BO, created_at_ms: 5 });
    const thought = (n: number, words: string) => ({ id: `ih_${n}`, talk_id: "it_1", talk_title: "Call", words, by: ADA, created_at_ms: 6 });
    at.thoughts.push(thought(1, "I talk for an hour, and it's *gone*!"), thought(2, "Once a day."));
    const app = await start(at.network, size);
    await toIdea(app);
    await app.waitFor("id:thought-ih_1");
    expect(app.texts()).toContain("I talk for an hour, and it's *gone*!");
    await app.press("id:thought-ask-ih_1");
    await app.waitFor("id:ask-text");
    await app.waitUntil(() => app.value("id:ask-text") === "About “I talk for an hour, and it's *gone*!”: ");
    if (size === "phone") await app.press("id:back");
    await pressWhenThere(app, "id:thought-delete-ih_1");
    await pressWhenThere(app, "id:idea-dialog-yes");
    await app.waitUntil(() => !app.shows("id:thought-ih_1"));
    await app.press("id:thought-open-ih_2");
    await says(app, "1 picked out so far");
    await app.press("id:talk-clear");
    await pressWhenThere(app, "id:idea-dialog-yes");
    await app.waitUntil(() => !app.shows("id:talk-split-count"));
    expect(at.thoughts.length).toBe(0);
  });
}

for (const size of ["wide", "phone"] as const) {
  test(`${size}: an idea with a line on it shows that line, one next step and one Add, and no empty sections`, async () => {
    const at = hub({ title: "Test idea", body: "Sample web pages turn into full apps." });
    const app = await start({ ...at.network, [`GET ${HUB}/v1/ideas/id_1/ask`]: { body: { thread_id: null, computer: MAC, computers: [MAC] } } }, size);
    await toIdea(app);
    await app.waitFor("id:idea-text");
    // Beside the page the conversation offers it, and where there is no room for one the page does.
    await app.waitFor("id:next-interview-me");
    for (const id of ["next-show-me", "next-draft-page", "idea-add", "idea-write"]) expect(app.shows(`id:${id}`)).toBe(true);
    for (const id of ["idea-sketches", "idea-detours", "idea-talks", "idea-files", "idea-thoughts"]) expect(app.shows(`id:${id}`)).toBe(false);
    await app.press("id:idea-add");
    await app.waitFor("id:talk-paste");
    // A side thought opens its box on the page, and Cancel takes the section away again.
    await app.press("id:detour-start");
    await app.waitFor("id:detour-title");
    await app.press("id:detour-not");
    await app.waitFor("id:idea-detours", { state: "gone" });
  });
}

test("a hub without ideas shows nothing of them", async () => {
  const at = hub(null);
  const app = await start({ ...at.network, [`GET ${HUB}/v1/ideas`]: { status: 404, body: { error: "not_found", message: "no" } } });
  await app.waitUntil(() => (app.requests() as Req[]).some((r) => r.url === `${HUB}/v1/ideas`));
  expect(app.shows("id:ideas-open")).toBe(false);
});

// ---- the shared list of actions (IDEA-036): the palette and the keys do what the buttons do --------

const palette = async (app: App) => {
  await app.keyboard.press("mod+k");
  await app.waitFor("id:palette");
};
/** What is typed goes to the search box, which has the focus. */
const find = async (app: App, words: string) => {
  for (const letter of words) await app.keyboard.press(letter === " " ? "space" : letter);
};
const shown = (app: App, words: string) => app.texts().some((t) => t === words);

test("the palette offers what the page's buttons do, and does it", async () => {
  const at = hub({ title: "Inbox", body: "One." });
  at.talks.push({ id: "it_1", title: "Interview with Ana", body: "It rings all day.", chars: 17, by: ADA, created_at_ms: 1 });
  const app = await start(at.network);
  await toIdea(app);
  await app.waitFor("id:talk-it_1");
  await palette(app);
  await app.waitFor("text:Edit the page");
  expect(shown(app, "Earlier wordings")).toBe(true);
  expect(shown(app, "Save the page")).toBe(false);
  await find(app, "ana");
  await app.waitFor("text:Open the notes Interview with Ana");
  await app.keyboard.press("enter");
  await app.waitFor("id:talk-page");
  // The talk's own actions now, and none of the page it was opened from.
  await app.waitFor("id:talk-split");
  await palette(app);
  await app.waitFor("text:Pick out what matters in these notes");
  expect(shown(app, "Edit the page")).toBe(false);
});

test("an action's keys do what its button does, and nothing while somebody types", async () => {
  const at = hub({ title: "Inbox", body: "One." });
  const app = await start(at.network);
  await toIdea(app);
  await app.waitFor("id:idea-write");
  await app.keyboard.press("e");
  await app.waitFor("id:idea-writer");
  await app.type("id:idea-text-edit", " Then more.");
  await app.keyboard.press("h");
  expect(app.shows("id:idea-wordings-page")).toBe(false);
  await app.keyboard.press("mod+s");
  await app.waitFor("id:idea-write");
  expect(at.wordings.at(-1)!.body).toContain("Then more.");
  await app.keyboard.press("h");
  await app.waitFor("id:idea-wordings-page");
});

test("keys wait while a dialog asks something, and a dimmed button's action is not offered", async () => {
  const at = hub({ title: "Inbox", body: "One." });
  const app = await start(at.network);
  await toIdea(app);
  await app.waitFor("id:idea-write");
  await palette(app);
  // Nothing is typed, so there is no question to send.
  await app.waitFor("text:Delete this idea");
  expect(shown(app, "Send your question")).toBe(false);
  await find(app, "delete this idea");
  await app.keyboard.press("enter");
  await app.waitFor("id:idea-dialog");
  await app.keyboard.press("e");
  expect(app.shows("id:idea-writer")).toBe(false);
  await app.press("id:idea-dialog-no");
  await app.waitUntil(() => !app.shows("id:idea-dialog"));
  await app.keyboard.press("e");
  await app.waitFor("id:idea-writer");
});

test("a person's keys.json gives an action other keys", async () => {
  const at = hub({ title: "Inbox", body: "One." });
  const app = await start({ ...at.network, [`GET ${HUB}/v1/ui/profile`]: { headers: { etag: '"e1"' }, body: { version: 1, etag: "e1", updated_at_ms: 1, profile: { version: 1, keys: { palette: "mod+p", "command:edit-page": "w", "command:earlier-wordings": null, help: "e" } } } } } as never);
  await toIdea(app);
  await app.waitFor("id:idea-write");
  await app.waitUntil(() => app.texts().some((t) => /^(⌘|⌃|Ctrl\+)P$/.test(t)));
  await app.keyboard.press("e");
  expect(app.shows("id:idea-writer")).toBe(false);
  await app.keyboard.press("w");
  await app.waitFor("id:idea-writer");
});

test("a person's own command with the name of an action and no keys has none, and one that can't run here leaves them", async () => {
  const at = hub({ title: "Inbox", body: "One." });
  const run = (what: object) => ({ version: 1, keys: { palette: "mod+p" }, commands: [{ id: "edit-page", title: "Mine", run: what }] });
  const withProfile = (profile: object) => start({ ...at.network, [`GET ${HUB}/v1/ui/profile`]: { headers: { etag: '"e1"' }, body: { version: 1, etag: "e1", updated_at_ms: 1, profile } } } as never);
  const ready = async (app: App, first?: () => Promise<void>) => {
    await toIdea(app);
    await app.waitFor("id:idea-write");
    await app.waitUntil(() => app.texts().some((t) => /^(⌘|⌃|Ctrl\+)P$/.test(t)));
    await first?.();
    await app.keyboard.press("e");
  };
  const theirs = await withProfile(run({ prompt: "Edit it." }));
  await ready(theirs);
  expect(theirs.shows("id:idea-writer")).toBe(false);
  expect(theirs.shows("text:Open a session first.")).toBe(false);
  // A command of `sm` runs where the app is on the person's own computer, as in a terminal: the palette
  // has it there, and only there it takes the action's keys.
  const local = await withProfile(run({ sm: ["status"] }));
  let mine = false;
  await ready(local, async () => {
    await local.keyboard.press("mod+p");
    await local.waitFor("id:palette");
    mine = shown(local, "Mine");
    await local.keyboard.press("mod+p");
    await local.waitUntil(() => !local.shows("id:palette"));
  });
  if (mine) expect(local.shows("id:idea-writer")).toBe(false);
  else await local.waitFor("id:idea-writer");
});

test("a person's own command with the name of an action keeps its keys", async () => {
  const at = hub({ title: "Inbox", body: "One." });
  const profile = { version: 1, keys: { palette: "mod+p", "command:edit-page": "w" }, commands: [{ id: "edit-page", title: "Edit with my prompt", run: { prompt: "Edit it." } }] };
  const app = await start({ ...at.network, [`GET ${HUB}/v1/ui/profile`]: { headers: { etag: '"e1"' }, body: { version: 1, etag: "e1", updated_at_ms: 1, profile } } } as never);
  await toIdea(app);
  await app.waitFor("id:idea-write");
  await app.waitUntil(() => app.texts().some((t) => /^(⌘|⌃|Ctrl\+)P$/.test(t)));
  await app.keyboard.press("w");
  expect(app.shows("id:idea-writer")).toBe(false);
  await app.keyboard.press("mod+p");
  await app.waitFor("text:Edit with my prompt");
  expect(shown(app, "Edit the page")).toBe(true);
});

test("See what changed is one press to the change, and one back to the page", async () => {
  const at = hub({ title: "Inbox", body: "One." });
  at.wordings.push({ id: "iv_2", number: 2, title: "Inbox", body: "One. Two.", by: { ...ADA, agent: "teumi" }, created_at_ms: 1_002, deleted: null, ...{ base: 1 } } as Wording);
  const app = await start(at.network);
  await toIdea(app);
  await pressWhenThere(app, "id:last-change-open");
  await app.waitFor("id:changes");
  expect(app.texts()).toContain("What changed");
  await app.press("id:back");
  await app.waitFor("id:idea-body");
  expect(app.shows("id:idea-wordings-page")).toBe(false);
});
