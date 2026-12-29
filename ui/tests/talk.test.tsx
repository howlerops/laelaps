// The Talk button (docs/ux/standard.md §7, IDEA-019) against a stub hub and a stub of the browser's half of
// the recorder (ui/web-host.js has its own tests): press, talk, Done, and what was said is a question.
import { expect, open, test } from "nsh/test";

const HUB = "https://hub.test";
const IDEA = `${HUB}/v1/ideas/id_1`;
const SESSION = JSON.stringify({ token: "t", user: { id: "u", display_name: "Ada" }, org: { id: "o", name: "Lab" }, role: "owner" });
const by = { id: "u", name: "Ada" };
const idea = { id: "id_1", title: "Inbox", body: "One.\nTwo.", version: 3, version_id: "iv_3", by, created_at_ms: 1, updated_at_ms: 1 };
const mac = { id: "mch_1", name: "macbook", presence: "online" };
const WORDS = "Make it for three.";
type Req = { method: string; url: string; body?: string | null; headers?: Record<string, string> };
type Answer = { status?: number; body?: unknown };
const LATER = { timeout: 20000 };
const sizes = { wide: { width: 1440, height: 900 }, phone: { width: 390, height: 844 } };

const start = async (size: keyof typeof sizes, options: { reader?: boolean; refuse?: Answer[]; kept?: string } = {}) => {
  const { reader = true, refuse = [], kept } = options;
  const reading = (state: string, why: string | null = null) => ({ state, done_ms: 0, total_ms: null, why, talk_id: state === "done" ? "it_1" : null });
  const hub = { read: null as unknown, ended: false, sound: "", there: !!kept, asked: 0, thread: null as string | null };
  const file = () => ({ id: "idf_1", name: "Recording of Dec 29 at 2:05 PM.m4a", mime_type: "audio/mp4", size: 9, by, created_at_ms: 1, url: `${IDEA}/files/idf_1/content?exp=1&sig=a`, reading: hub.read });
  const begun = () => ({ id: "idf_1", name: "Recording", size: null, part_size: 4194304, at: hub.sound.length, heard_at_ms: Date.now(), file: null });
  const done = () => (hub.read as { state?: string } | null)?.state === "done";
  const talk = { id: "it_1", title: "Recording of Dec 29 at 2:05 PM", chars: WORDS.length, by, created_at_ms: 1 };
  const network = {
    [`GET ${HUB}/v1/machines`]: { body: { machines: [] } },
    [`GET ${HUB}/v1/threads`]: { body: { threads: [] } },
    [`GET ${HUB}/v1/workspaces`]: { body: { workspaces: [] } },
    [`GET ${HUB}/v1/github/repos`]: { body: { accounts: [], installations: [], repos: [], install_url: null, master_key: true, truncated: false } },
    [`GET ${HUB}/v1/auth/options`]: { body: { email: true, github: false } },
    [`GET ${HUB}/v1/ideas`]: { body: { ideas: [{ ...idea, body: undefined }], next: null } },
    [`GET ${IDEA}`]: { body: idea },
    [`GET ${IDEA}/thoughts`]: { body: { thoughts: [] } },
    [`GET ${IDEA}/sketches`]: { body: { sketches: [] } },
    [`GET ${IDEA}/talks`]: () => ({ body: { talks: done() ? [talk] : [] } }),
    [`GET ${IDEA}/files`]: () => ({ body: { files: hub.there ? [file()] : [], deleted: [], reader, arriving: [] } }),
    [`POST ${IDEA}/files/*`]: () => {
      hub.asked++;
      hub.read = reading("reading");
      return { status: 202, body: file() };
    },
    [`POST ${IDEA}/uploads`]: () => ({ status: 201, body: begun() }),
    [`PUT ${IDEA}/uploads/*`]: (r: Req) => {
      hub.sound += r.body ?? "";
      return { body: begun() };
    },
    [`POST ${IDEA}/uploads/*`]: () => {
      hub.there = true;
      return { body: file() };
    },
    [`GET ${HUB}/sound/*`]: (r: Req) => ({ body: r.url.split("/sound/")[1] }),
    [`GET ${IDEA}/ask`]: () => ({ body: { thread_id: hub.thread, computer: mac, computers: [mac] } }),
    [`POST ${IDEA}/ask`]: () => {
      const no = refuse.shift();
      if (no) return no;
      hub.thread = "th_1";
      return { status: 202, body: { thread_id: "th_1", task_id: "tk_1", computer: mac, text: WORDS } };
    },
    [`POST ${HUB}/v1/threads/th_1/subscribe-ticket`]: { status: 503, body: {} },
  };
  const said = "sound";
  const handlers = {
    "record.state": () => ({ supported: true }),
    "record.start": () => ({ id: "r1", type: "audio/mp4" }),
    "record.look": (({ from, to }: { from: number; to: number }) => ({ size: said.length, seconds: 5, level: 0.3, quiet: false, ended: hub.ended, why: null, head: null, url: said.length > from && to > from ? `${HUB}/sound/${said.slice(from, to)}` : null })) as never,
    "record.stop": () => (hub.ended = true),
    "record.close": () => true,
  };
  const storage = { "sm.hub": HUB, "sm.session": SESSION, ...(kept ? { "laelaps.said.u.id_1": kept } : {}) };
  // The browser's half is a stub headless only.
  const app = await open("../App.tsx", { storage, network: network as never, host: { handlers: handlers as never }, ...sizes[size] }).catch((error) => {
    if ((error as { code?: string }).code === "ERR_NSH_TEST_UNSUPPORTED") return null;
    throw error;
  });
  if (!app) return null;
  await app.waitFor("id:ideas-open");
  await app.press("id:ideas-open");
  await app.waitFor("id:idea-id_1");
  await app.press("id:idea-id_1");
  await app.waitFor("id:idea-text");
  const asks = () => (app.requests() as Req[]).filter((r) => r.method === "POST" && r.url === `${IDEA}/ask`);
  return { app, hub, asks, reading, says: (words: string) => app.waitUntil(() => app.texts().some((t) => t.includes(words)), LATER) };
};

for (const size of ["wide", "phone"] as const) {
  test(`${size}: what was said goes to Teumi once its words are there, once`, async () => {
    const got = await start(size);
    if (!got) return;
    const { app, hub, asks, reading, says } = got;
    await app.waitFor("id:talk", LATER);
    await app.press("id:talk");
    await says("Listening 0:05");
    expect(app.shows("id:talk")).toBe(false);
    await app.press("id:talk-done");
    await app.waitFor("id:landing", LATER);
    await says("Writing down what you said");
    expect(asks().length).toBe(0);
    hub.read = reading("done");
    await app.waitUntil(() => asks().length === 1, LATER);
    expect(JSON.parse(asks()[0]!.body!)).toEqual({ talk: "it_1" });
    expect(asks()[0]!.headers?.["idempotency-key"]).toBe("said.it_1");
    // It reads as what was said, in the conversation.
    await app.waitFor("id:ask-sent", LATER);
    await says(WORDS);
    expect(app.shows("id:landing")).toBe(false);
    await app.waitFor("id:talk", LATER);
    await new Promise((r) => setTimeout(r, 2500));
    expect(asks().length).toBe(1);
  });
}

test("what can't be written down says why, can be tried again, or stays with the person", async () => {
  const got = await start("wide");
  if (!got) return;
  const { app, hub, asks, reading, says } = got;
  await app.waitFor("id:talk", LATER);
  await app.press("id:talk");
  await app.waitFor("id:talk-done", LATER);
  await app.press("id:talk-done");
  await app.waitFor("id:landing", LATER);
  hub.read = reading("failed", "no_words");
  await says("No words were heard in this recording.");
  await app.press("id:landing-again");
  await app.waitUntil(() => hub.asked === 2, LATER);
  await says("Writing down what you said");
  await app.press("id:landing-drop");
  await app.waitFor("id:landing", { state: "gone", ...LATER });
  hub.read = reading("done");
  await app.waitFor("id:talk-it_1", LATER);
  expect(asks().length).toBe(0);
});

test("a page that was closed meanwhile goes on with it, and an old one lets it be", async () => {
  const at = (ago: number) => JSON.stringify({ file: "idf_1", at: Date.now() - ago });
  const got = await start("wide", { kept: at(60_000) });
  if (!got) return;
  // Nobody had asked for its words yet.
  await got.app.waitUntil(() => got.hub.asked === 1, LATER);
  got.hub.read = got.reading("done");
  await got.app.waitUntil(() => got.asks().length === 1, LATER);

  const old = (await start("wide", { kept: at(2 * 60 * 60_000) }))!;
  old.hub.read = old.reading("done");
  await old.app.waitFor("id:talk-it_1", LATER);
  expect(old.app.shows("id:landing")).toBe(false);
  expect(old.asks().length).toBe(0);
});

test("one that Teumi didn't get waits, one press from going", async () => {
  const got = await start("wide", { kept: JSON.stringify({ file: "idf_1", at: Date.now() }), refuse: [{ status: 500, body: { error: "internal", message: "no" } }] });
  if (!got) return;
  const { app, hub, asks, reading } = got;
  hub.read = reading("done");
  await app.waitFor("id:ask-unsent", LATER);
  await app.press("id:ask-say-again");
  await app.waitFor("id:ask-sent", LATER);
  expect(asks().map((r) => r.headers?.["idempotency-key"])).toEqual(["said.it_1", "said.it_1"]);
  expect(app.shows("id:ask-unsent")).toBe(false);
});

test("where the hub writes nothing down there is no Talk", async () => {
  const got = await start("wide", { reader: false });
  if (!got) return;
  await got.app.waitUntil(() => (got.app.requests() as Req[]).some((r) => r.url === `${IDEA}/files`), LATER);
  await new Promise((r) => setTimeout(r, 500));
  expect(got.app.shows("id:talk")).toBe(false);
});
