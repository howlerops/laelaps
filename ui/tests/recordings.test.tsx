// A recording on an idea that becomes a talk (client-api.md §5.21, TALK-003) against a stub hub: how far it
// is read, why one stopped, Try again, and what a person sees where nothing reads recordings.
import { expect, open, test } from "nsh/test";
import { type IdeaFile, type Reading, readSoFar, whyNot } from "../ideaFiles";

const HUB = "https://hub.test";
const FILES = `${HUB}/v1/ideas/id_1/files`;
const MINUTE = 60_000;
type Req = { method: string; url: string; body?: string | null; headers?: Record<string, string> };
type App = Awaited<ReturnType<typeof open>>;

const reading = (now: Partial<Reading> = {}): Reading => ({ state: "reading", done_ms: 0, total_ms: null, why: null, talk_id: null, ...now });
const file = (n: number, name: string, mime_type: string, now: Reading | null = null): IdeaFile => ({ id: `idf_${n}`, name, mime_type, size: 1200, by: { id: "u2", name: "Bo" }, created_at_ms: Date.now() - 120_000, url: `${FILES}/idf_${n}/content?exp=1&sig=a`, reading: now });

/** `asked` is what the hub answers when a recording's text is asked for, in order; past them it begins. */
const start = async (files: IdeaFile[], reader = true, asked: { status: number; body: unknown }[] = []) => {
  const sent: Req[] = [];
  const read = (r: Req) => {
    sent.push(r);
    const next = asked.shift();
    if (next) return next;
    const one = files.find((f) => r.url.endsWith(`/${f.id}/read`))!;
    one.reading = reading({ done_ms: one.reading?.done_ms ?? 0, total_ms: one.reading?.total_ms ?? null });
    return { status: 202, body: one };
  };
  const keep = (r: Req) => {
    sent.push(r);
    const made = file(files.length + 1, decodeURIComponent(r.url.split("name=")[1]), r.headers?.["content-type"] ?? "");
    files.unshift(made);
    return { status: 201, body: made };
  };
  const network = { [`GET ${FILES}`]: () => ({ body: { files, deleted: [], reader } }), [`POST ${FILES}?name=*`]: keep, [`POST ${FILES}/*`]: read };
  const app = await open("./RecordingsAlone.tsx", { network: network as never, width: 700, height: 900 });
  await app.waitFor("id:idea-add");
  return { app, sent };
};
/** The page reads the list every five seconds. */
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

test("a talk goes up, is read, and says how far it is", async () => {
  const files: IdeaFile[] = [];
  const { app, sent } = await start(files);
  if (!headless(app)) return;
  app.onPick(() => [{ name: "Walk.m4a", type: "audio/x-m4a", data: new Uint8Array([1]) }]);
  await add(app, "id:talk-upload");
  await app.waitFor("id:recording-idf_1");
  expect(sent.map((r) => r.url)).toEqual([`${FILES}?name=Walk.m4a`, `${FILES}/idf_1/read`]);
  await says(app, "Turning it into text");
  files[0].reading = reading({ done_ms: 12.6 * MINUTE, total_ms: 40.2 * MINUTE });
  await says(app, "Turning it into text: 12 of 40 minutes");
  // Its text is a talk now: nothing of the reading stays, and the recording does.
  files[0].reading = reading({ state: "done", done_ms: 40 * MINUTE, talk_id: "idt_1" });
  await app.waitFor("id:recording-idf_1", { state: "gone", ...LATER });
  expect(app.shows("id:file-idf_1")).toBe(true);
  expect(app.shows("id:file-text-idf_1")).toBe(false);
});

test("what is not a recording never goes up as a talk", async () => {
  const { app, sent } = await start([]);
  if (!headless(app)) return;
  app.onPick(() => [{ name: "plan.pdf", type: "application/pdf", data: new Uint8Array([1]) }]);
  await add(app, "id:talk-upload");
  await says(app, "This is not a recording.");
  expect(app.shows("id:again-plan.pdf")).toBe(false);
  await app.press("id:drop-plan.pdf");
  await app.waitFor("id:sending-plan.pdf", { state: "gone" });
  expect(sent.length).toBe(0);
});

test("one that stopped says why, and is tried again", async () => {
  const stopped = reading({ state: "failed", why: "no_answer", done_ms: 12 * MINUTE, total_ms: 40 * MINUTE });
  const { app, sent } = await start([file(1, "Walk.m4a", "audio/mp4", stopped)], true, [{ status: 503, body: { error: "down", message: "down" } }]);
  await says(app, "The computer that turns recordings into text didn't answer.");
  await app.press("id:recording-again-idf_1");
  await says(app, "That didn't go through (503).");
  await app.press("id:recording-again-idf_1");
  await says(app, "Turning it into text: 12 of 40 minutes");
  await app.waitFor("id:recording-again-idf_1", { state: "gone" });
  expect(sent.map((r) => r.url)).toEqual([`${FILES}/idf_1/read`, `${FILES}/idf_1/read`]);
});

test("a recording that is there already gets its text from its own row", async () => {
  const { app } = await start([file(1, "Walk.m4a", "audio/mp4"), file(2, "plan.pdf", "application/pdf")]);
  await app.waitFor("id:file-text-idf_1");
  expect(app.shows("id:file-text-idf_2")).toBe(false);
  await app.press("id:file-text-idf_1");
  await app.waitFor("id:recording-idf_1");
  await says(app, "Walk.m4a is being turned into text. It will be under Notes and recordings.");
  await app.waitFor("id:file-text-idf_1", { state: "gone" });
});

test("where nothing reads recordings the page says so, and offers no button", async () => {
  const { app } = await start([file(1, "Walk.m4a", "audio/mp4")], false);
  await says(app, "Recordings can't be turned into text yet.");
  expect(app.shows("id:file-text-idf_1")).toBe(false);
  expect(app.shows("id:talk-upload")).toBe(false);
});

test("how far and why, in words", () => {
  expect(readSoFar(reading())).toBe("Turning it into text");
  expect(readSoFar(reading({ done_ms: 90_000, total_ms: 100_000 }))).toBe("Turning it into text: 1 minute so far");
  expect(readSoFar(reading({ done_ms: 50_000, total_ms: 100_000 }))).toBe("Turning it into text");
  expect(readSoFar(reading({ done_ms: 41 * MINUTE, total_ms: 40 * MINUTE }))).toBe("Turning it into text: 40 of 40 minutes");
  expect(whyNot(reading({ why: "unreadable" }))).toBe("This recording can't be opened. It may be damaged.");
  expect(whyNot(reading({ why: "something new" }))).toBe("Something went wrong while it was read. What was read so far is kept.");
});
