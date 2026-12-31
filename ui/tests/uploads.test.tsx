// A large file on an idea (client-api.md §5.21, IDEA-017) against a stub hub that keeps its parts: it goes
// up a part at a time, goes on after a dropped connection, and after the page was closed.
import { expect, open, test } from "nsh/test";
import { sendingText, sizeProblem, teumiReads } from "../ideaFiles";
import { type Arriving, FILE_MAX, keyOf, pace } from "../uploads";

const HUB = "https://hub.test";
const IDEA = `${HUB}/v1/ideas/id_1`;
const MB = 1024 * 1024;
const PART = 4 * MB;
type Req = { method: string; url: string; body?: string | null; headers?: Record<string, string> };
type Answer = { status?: number; body?: unknown; error?: string };
type App = Awaited<ReturnType<typeof open>>;

const film = (size: number) => ({ name: "Walk.mov", type: "video/quicktime", data: new Uint8Array(size).fill(7) });
/** A hub that has `had` bytes of the film already. `cut` answers instead of it, in order, to what brings bytes. */
const start = async (size: number, had = 0, cut: (Answer | "offline" | null)[] = [], arriving: Arriving[] = []) => {
  const state = { at: had, files: [] as unknown[], calls: [] as string[], keys: [] as string[], arriving };
  const about = (file: unknown = null) => ({ id: "idf_1", name: "Walk.mov", size, part_size: PART, at: state.at, heard_at_ms: Date.now(), file });
  const begin = (r: Req): Answer => {
    state.calls.push("begin");
    state.keys.push(r.headers?.["idempotency-key"] ?? "");
    state.arriving = [];
    return { status: 201, body: about() };
  };
  const bytes = (r: Req): Answer => {
    const at = Number(r.url.split("at=")[1]);
    state.calls.push(`bytes ${at / MB}`);
    const next = cut.shift();
    if (next && next !== "offline") return next;
    if (at === state.at) state.at = Math.min(at + PART, size);
    // They got there, and the answer did not get back.
    return next ? { error: "the connection was lost" } : { body: about() };
  };
  const finish = (): Answer => {
    state.calls.push("finish");
    const file = { id: "idf_1", idea_id: "id_1", name: "Walk.mov", mime_type: "video/quicktime", size, by: { id: "u", name: "Ada" }, created_at_ms: Date.now(), url: `${IDEA}/files/idf_1/content?exp=1&sig=a`, reading: null };
    state.files = [file];
    return { status: 201, body: file };
  };
  const gone = (): Answer => {
    state.calls.push("drop");
    state.arriving = [];
    return { body: { id: "idf_1", deleted: true } };
  };
  const network = {
    [`GET ${IDEA}/files`]: () => ({ body: { files: state.files, deleted: [], reader: false, arriving: state.arriving } }),
    [`POST ${IDEA}/uploads`]: begin,
    [`PUT ${IDEA}/uploads/idf_1?at=*`]: bytes,
    [`POST ${IDEA}/uploads/idf_1/finish`]: finish,
    [`DELETE ${IDEA}/uploads/idf_1`]: gone,
  };
  const app = await open("./IdeaFilesAlone.tsx", { network: network as never, width: 700, height: 800 });
  await app.waitFor("id:idea-add");
  return { app, state };
};
const LATER = { timeout: 15000 };
/** From the page's one Add button. */
const add = async (app: App, id: string) => {
  await app.waitFor("id:idea-add");
  await app.press("id:idea-add");
  await app.waitFor(id);
  await app.press(id);
};
const says = (app: App, words: string) => app.waitUntil(() => app.texts().some((t) => t.includes(words)), LATER);
/** Files are picked headless only: with `--target tui` or `web` a test ends there. */
const headless = (app: App): boolean => {
  try {
    app.audio();
    return true;
  } catch (error) {
    if ((error as { code?: string }).code === "ERR_NSH_TEST_UNSUPPORTED") return false;
    throw error;
  }
};

test("a large file goes up in parts", async () => {
  const { app, state } = await start(10 * MB);
  if (!headless(app)) return;
  app.onPick(() => [film(10 * MB)]);
  await add(app, "id:file-add");
  await app.waitFor("id:file-idf_1", LATER);
  expect(state.calls).toEqual(["begin", "bytes 0", "bytes 4", "bytes 8", "finish"]);
  expect(app.shows("id:sending-Walk.mov")).toBe(false);
  await says(app, "Video, 10 MB");
});

test("it goes on by itself after the connection dropped, from what the hub has", async () => {
  const { app, state } = await start(10 * MB, 0, [null, "offline", { status: 503, body: { error: "down", message: "down" } }]);
  if (!headless(app)) return;
  app.onPick(() => [film(10 * MB)]);
  await add(app, "id:file-add");
  await says(app, "No connection. This goes on by itself from 4 of 10 MB.");
  await app.waitFor("id:file-idf_1", LATER);
  expect(state.calls).toEqual(["begin", "bytes 0", "bytes 4", "bytes 4", "bytes 4", "bytes 8", "finish"]);
});

test("the same file, added again, goes on from where it stopped", async () => {
  const stopped = { id: "idf_1", name: "Walk.mov", size: 10 * MB, at: 8 * MB, heard_at_ms: Date.now() - 3_600_000 };
  const { app, state } = await start(10 * MB, 8 * MB, [], [stopped]);
  await says(app, "It stopped at 8 of 10 MB. Add the same file again and it goes on from there.");
  if (!headless(app)) return;
  app.onPick(() => [film(10 * MB)]);
  await add(app, "id:file-add");
  await app.waitFor("id:file-idf_1", LATER);
  expect(state.calls).toEqual(["begin", "bytes 8", "finish"]);
  expect(app.shows("id:arriving-idf_1")).toBe(false);
});

test("one that stopped can be taken away, and one that another page is sending is left alone", async () => {
  const { app, state } = await start(10 * MB, 0, [], [{ id: "idf_1", name: "Walk.mov", size: 10 * MB, at: 0, heard_at_ms: Date.now() - 3_600_000 }]);
  await app.press("id:arriving-drop-idf_1");
  await app.waitFor("id:arriving-idf_1", { state: "gone", ...LATER });
  expect(state.calls).toEqual(["drop"]);
  const { app: other } = await start(10 * MB, 0, [], [{ id: "idf_1", name: "Walk.mov", size: 10 * MB, at: 4 * MB, heard_at_ms: Date.now() - 5000 }]);
  await says(other, "On its way from another page: 4 of 10 MB");
  expect(other.shows("id:arriving-drop-idf_1")).toBe(false);
});

test("a file on its way can be taken away, and nothing more of it is sent", async () => {
  const { app, state } = await start(40 * MB, 0, [null, "offline"]);
  if (!headless(app)) return;
  app.onPick(() => [film(40 * MB)]);
  await add(app, "id:file-add");
  await says(app, "No connection.");
  await app.press("id:drop-Walk.mov");
  await app.waitUntil(() => state.calls.includes("drop"), LATER);
  const sent = state.calls.length;
  await new Promise((resolve) => setTimeout(resolve, 2500));
  expect(state.calls.length).toBe(sent);
  expect(app.shows("id:sending-Walk.mov")).toBe(false);
});

test("what the hub refuses says why and waits for a person", async () => {
  const { app, state } = await start(10 * MB, 0, [{ status: 409, body: { error: "no_room", message: "there is no room left for files" } }]);
  if (!headless(app)) return;
  app.onPick(() => [film(10 * MB)]);
  await add(app, "id:file-add");
  await says(app, "There is no room left for files.");
  await app.press("id:again-Walk.mov");
  await app.waitFor("id:file-idf_1", LATER);
  expect(state.calls).toEqual(["begin", "bytes 0", "begin", "bytes 0", "bytes 4", "bytes 8", "finish"]);
  expect(new Set(state.keys).size).toBe(1);
});

test("a page that opens right after another closed says after a while that it can go on", async () => {
  // The hub's answer stays the same; only time passes.
  const heard_at_ms = Date.now() - 3 * 60_000 + 3000;
  const { app } = await start(6 * MB, 4 * MB, [], [{ id: "idf_1", name: "Walk.mov", size: 6 * MB, at: 4 * MB, heard_at_ms }]);
  await says(app, "On its way from another page");
  await says(app, "Add the same file again and it goes on from there.");
  expect(app.shows("id:arriving-drop-idf_1")).toBe(true);
});

test("a slow line gets smaller pieces, and larger ones again", () => {
  const speed = pace(PART);
  expect(speed.end(0, 9 * MB)).toBe(PART);
  expect(speed.end(5 * MB, 9 * MB)).toBe(8 * MB);
  speed.slower();
  expect(speed.end(0, 9 * MB)).toBe(MB);
  for (let n = 0; n < 9; n++) speed.slower();
  expect(speed.end(0, 9 * MB)).toBe(64 * 1024);
  speed.took(60_000);
  expect(speed.end(0, 9 * MB)).toBe(64 * 1024);
  for (let n = 0; n < 9; n++) speed.took(100);
  expect(speed.end(0, 3 * MB)).toBe(3 * MB);
});

test("the same file has the same key, and another one another", () => {
  const picked = { name: "Walk.mov", type: "video/quicktime", size: 5 * MB, file: null, changed: 1_798_000_000_000 };
  const key = keyOf(picked);
  expect(/^[A-Za-z0-9_:.-]{1,128}$/.test(key)).toBe(true);
  expect(keyOf({ ...picked })).toBe(key);
  for (const other of [{ name: "Walk 2.mov" }, { size: 5 * MB + 1 }, { changed: 1_798_000_000_001 }]) expect(keyOf({ ...picked, ...other }) === key).toBe(false);
  // Without a time nothing says that it is the same file.
  expect(keyOf({ ...picked, changed: 0 }) === keyOf({ ...picked, changed: 0 })).toBe(false);
});

test("sizes and words", () => {
  expect([sizeProblem(0), sizeProblem(1), sizeProblem(FILE_MAX), sizeProblem(FILE_MAX + 1)]).toEqual(["This file is empty.", undefined, undefined, "This file is over 500 MB."]);
  const picked = { name: "a", type: "", size: 200 * MB, file: null };
  expect(sendingText({ key: "k", picked })).toBe("Adding…");
  expect(sendingText({ key: "k", picked, progress: { at: 12.9 * MB, waiting: false } })).toBe("Adding: 12 of 200 MB");
  expect([teumiReads({ mime_type: "application/pdf", size: 20 * MB }), teumiReads({ mime_type: "application/pdf", size: 20 * MB + 1 })]).toEqual([true, false]);
});
