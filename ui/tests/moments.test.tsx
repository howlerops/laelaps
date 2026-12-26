// Hearing what was said and marking thoughts (client-api.md §5.21, IDEA-020) against a stub hub: a sentence
// of a talk plays from where it was said, and a person keeps one themselves. That a thought stops where it
// ends was seen in a browser: the player here does not move.
import { expect, open, test } from "nsh/test";
import { sentencesOf, thoughtIn } from "../moments";

const HUB = "https://hub.test";
const IDEA = `${HUB}/v1/ideas/id_1`;
const ADA = { id: "u", name: "Ada" };
const SESSION = JSON.stringify({ token: "t", user: { id: "u", display_name: "Ada" }, org: { id: "o", name: "Lab" }, role: "owner" });
const BODY = "Héllo there. 你好吗？ Now what?\n\nWe build it.";
type Req = { method: string; url: string; body?: string | null };
type App = Awaited<ReturnType<typeof open>>;

/** The sentences as the hub cuts them: bytes of UTF-8, and milliseconds. */
const cut = (heard: boolean) => {
  const bytes = (text: string) => new TextEncoder().encode(text).length;
  let at = 0;
  return ["Héllo there.", "你好吗？", "Now what?", "We build it."].map((words, n) => {
    const start = BODY.indexOf(words, at);
    at = start + words.length;
    const from = bytes(BODY.slice(0, start));
    return [from, from + bytes(words), heard ? n * 10_000 : null, heard ? n * 10_000 + 4000 : null] as [number, number, number | null, number | null];
  });
};

const start = async (options: { heard?: boolean; size?: { width: number; height: number }; mime?: string } = {}) => {
  const { heard = true, size = { width: 1440, height: 900 }, mime = "audio/webm" } = options;
  const sentences = cut(heard);
  const talk = { id: "it_1", title: "Walk", chars: 40, by: ADA, created_at_ms: 5 };
  const made = (id: string, from: number, to: number) => ({ id, talk_id: "it_1", talk_title: "Walk", words: BODY.slice(0, 12), start: sentences[from - 1][0], end: sentences[to - 1][1], said: heard ? [sentences[from - 1][2], sentences[to - 1][3]] : null, by: ADA, created_at_ms: 6 });
  const state = { thoughts: [made("ih_1", 1, 1)] as unknown[], marked: [] as unknown[], full: false };
  const file = { id: "idf_1", name: "Walk.webm", mime_type: mime, size: 9, by: ADA, created_at_ms: 4, url: `${IDEA}/files/idf_1/content?exp=1&sig=a`, reading: { state: "done", done_ms: 1, total_ms: 1, why: null, talk_id: "it_1" } };
  const idea = { id: "id_1", title: "Inbox", body: "One.", version: 1, version_id: "iv_1", by: ADA, created_at_ms: 1, updated_at_ms: 2 };
  const network = {
    [`GET ${HUB}/v1/machines`]: { body: { machines: [] } },
    [`GET ${HUB}/v1/threads`]: { body: { threads: [] } },
    [`GET ${HUB}/v1/workspaces`]: { body: { workspaces: [] } },
    [`GET ${HUB}/v1/github/repos`]: { body: { accounts: [], installations: [], repos: [], install_url: null, master_key: true, truncated: false } },
    [`GET ${HUB}/v1/auth/options`]: { body: { email: true, github: false } },
    [`GET ${HUB}/v1/ideas`]: { body: { ideas: [idea], next: null } },
    [`GET ${IDEA}`]: { body: idea },
    [`GET ${IDEA}/versions`]: { body: { versions: [], next: null } },
    [`GET ${IDEA}/ask`]: { body: { thread_id: null, computer: null, computers: [] } },
    [`GET ${IDEA}/sketches`]: { body: { sketches: [] } },
    [`GET ${IDEA}/files`]: { body: { files: heard ? [file] : [], deleted: [], reader: true, arriving: [] } },
    [`GET ${IDEA}/talks`]: { body: { talks: [talk] } },
    [`GET ${IDEA}/talks/it_1`]: { body: { ...talk, body: BODY, sentences } },
    [`GET ${IDEA}/thoughts`]: () => ({ body: { thoughts: state.thoughts } }),
    [`POST ${IDEA}/thoughts`]: (r: Req) => {
      const asked = JSON.parse(r.body ?? "{}");
      state.marked.push(asked);
      if (state.full) return { status: 409, body: { error: "thought_there", message: "no" } };
      const thought = made(`ih_${state.thoughts.length + 1}`, asked.from, asked.to);
      state.thoughts.push(thought);
      return { status: 201, body: thought };
    },
  };
  const app = await open("../App.tsx", { storage: { "sm.hub": HUB, "sm.session": SESSION }, network: network as never, ...size });
  await there(app, "id:ideas-open");
  await there(app, "id:idea-id_1");
  await app.waitFor("id:thought-ih_1");
  return { app, state };
};
const there = async (app: App, id: string) => {
  await app.waitFor(id);
  await app.press(id);
};
const says = (app: App, words: string) => app.waitUntil(() => app.texts().some((t) => t.includes(words)), { timeout: 15000 });
/** What was asked of the speaker is known headless only. */
const heardOf = (app: App) => {
  try {
    return app.audio().map((c) => ({ ...c }) as { command: string; src: string; position?: number | null });
  } catch (error) {
    if ((error as { code?: string }).code === "ERR_NSH_TEST_UNSUPPORTED") return null;
    throw error;
  }
};

test("a sentence is found in the talk whatever letters come before it", () => {
  const all = sentencesOf({ id: "it_1", title: "", chars: 0, by: ADA, created_at_ms: 1, body: BODY, sentences: cut(true) } as never);
  expect(all.map((s) => s.words)).toEqual(["Héllo there.", "你好吗？", "Now what?", "We build it."]);
  expect(all.map((s) => s.gap)).toEqual(["", " ", " ", "\n\n"]);
  const thought = { id: "a", start: all[1].start, end: all[2].end } as never;
  expect([0, 1, 2, 3].map((n) => !!thoughtIn([thought], all[n], all[n]))).toEqual([false, true, true, false]);
  expect(!!thoughtIn([thought], all[0], all[3])).toBe(true);
});

/** Where the sound was sent to, and what it was told last. */
const sentTo = (app: App) => heardOf(app)!.filter((c) => c.command === "seek").at(-1)?.position;
const last = (app: App) => heardOf(app)!.at(-1)?.command;

test("a thought is heard from where it was said, one voice at a time", async () => {
  const { app } = await start();
  if (!heardOf(app)) return;
  await app.press("id:thought-hear-ih_1");
  await says(app, "Pause");
  expect(heardOf(app)!.find((c) => c.command === "open")!.src).toBe(`${IDEA}/files/idf_1/content?exp=1&sig=a`);
  expect(sentTo(app)).toBe(0);
  await app.press("id:thought-hear-ih_1");
  expect(last(app)).toBe("pause");
  await says(app, "Hear it");
  await app.press("id:thought-hear-ih_1");
  await app.waitUntil(() => last(app) === "resume");
  // The file's own player starts: one voice at a time.
  await app.press("id:file-play-idf_1");
  await says(app, "Hear it");
  expect(heardOf(app)!.some((c) => c.command === "close")).toBe(true);
  await app.press("id:thought-hear-ih_1");
  await app.waitUntil(() => app.texts().includes("Play"));
});

for (const size of [undefined, { width: 390, height: 844 }]) {
  test(`${size ? "phone" : "wide"}: a sentence plays, and it and the next one are kept as a thought`, async () => {
    const { app, state } = await start({ size });
    if (!heardOf(app)) return;
    await app.press("id:thought-open-ih_1");
    await says(app, "Press a sentence to hear it, or to keep it as a thought.");
    await app.press("text:你好吗？");
    await app.waitFor("id:talk-bar");
    expect(sentTo(app)).toBe(9.7);
    await says(app, "0:09 / 1:00");
    await app.press("id:talk-play");
    expect(last(app)).toBe("pause");
    await app.press("id:talk-play");
    expect(last(app)).toBe("resume");
    await app.press("id:talk-more");
    state.full = true;
    await app.press("id:talk-keep");
    await says(app, "Some of this is a thought already.");
    state.full = false;
    await app.press("id:talk-keep");
    await says(app, "Kept. It's under Thoughts, on the idea's page.");
    expect(state.marked).toEqual([{ talk: "it_1", from: 2, to: 3 }, { talk: "it_1", from: 2, to: 3 }]);
    expect(app.shows("id:talk-keep")).toBe(false);
    await says(app, "2 thoughts so far");
    await app.press("text:Héllo there.");
    await says(app, "This is a thought already.");
    expect(sentTo(app)).toBe(0);
    await app.press("id:talk-close");
    expect(app.shows("id:talk-bar")).toBe(false);
    expect(last(app)).toBe("close");
    // Leaving the talk ends its sound too.
    await app.press("text:We build it.");
    await app.waitUntil(() => last(app) === "resume");
    expect(sentTo(app)).toBe(29.7);
    await app.press("id:back");
    await app.waitUntil(() => last(app) === "close");
    await app.waitFor("id:thought-ih_2");
  });
}

test("a pasted talk has no sound, and its sentences are kept all the same", async () => {
  const { app, state } = await start({ heard: false });
  expect(app.shows("id:thought-hear-ih_1")).toBe(false);
  await app.press("id:thought-open-ih_1");
  await says(app, "Press a sentence to keep it as a thought.");
  if (!heardOf(app)) return;
  await app.press("text:Now what?");
  await app.waitFor("id:talk-keep");
  expect(app.shows("id:talk-play")).toBe(false);
  await app.press("id:talk-keep");
  await app.waitUntil(() => state.marked.length === 1);
  expect(state.marked).toEqual([{ talk: "it_1", from: 3, to: 3 }]);
});

test("an MP3 says that it may be off", async () => {
  const { app } = await start({ mime: "audio/mpeg" });
  if (!heardOf(app)) return;
  await app.press("id:thought-open-ih_1");
  await says(app, "Press a sentence to hear it");
  await app.press("text:Now what?");
  await says(app, "With an MP3 it may start some seconds off.");
});
