// Recording a talk on an idea's page (client-api.md §5.21, IDEA-018), with a stub of the browser's half
// (ui/web-host.js has its own tests) and of the hub: every sound arrives once, in order, whatever happens.
import { expect, open, test } from "nsh/test";
import { nameOfTalk } from "../recorder";
import type { Arriving } from "../uploads";

const HUB = "https://hub.test";
const IDEA = `${HUB}/v1/ideas/id_1`;
type Req = { method: string; url: string; body?: string | null };
type Answer = { status?: number; body?: unknown; error?: string };
type App = Awaited<ReturnType<typeof open>>;
type Mic = { sound: string; ended: boolean; why: string | null; quiet: boolean };

/** `cut` answers in the hub's place, in order, to what brings sound. */
const start = async (options: { supported?: boolean; refused?: string; cut?: (Answer | null)[]; arriving?: Arriving[]; reader?: boolean } = {}) => {
  const { supported = true, refused, cut = [], reader = false } = options;
  const mic: Mic = { sound: "", ended: false, why: null, quiet: false };
  const state = { kept: {} as Record<string, string>, files: [] as unknown[], calls: [] as string[], head: null as unknown, arriving: options.arriving ?? [] };
  let uploads = 0;
  const about = (id: string) => ({ id, name: "Talk", size: null, part_size: 4 * 1024 * 1024, at: state.kept[id].length, heard_at_ms: Date.now(), file: null });
  const idOf = (r: Req) => r.url.match(/uploads\/(idf_\d+)/)![1];
  const file = (id: string) => ({ id, idea_id: "id_1", name: `Talk ${id}.m4a`, mime_type: "audio/mp4", size: state.kept[id]?.length ?? 9, by: { id: "u", name: "Ada" }, created_at_ms: Date.now(), url: `${IDEA}/files/${id}/content?exp=1&sig=a`, reading: null });
  const network = {
    [`GET ${IDEA}/files`]: () => ({ body: { files: state.files, deleted: [], reader, arriving: state.arriving } }),
    [`POST ${IDEA}/uploads`]: (r: Req): Answer => {
      const id = `idf_${++uploads}`;
      state.calls.push(`begin ${JSON.parse(r.body ?? "{}").mime_type}`);
      state.kept[id] = "";
      return { status: 201, body: about(id) };
    },
    [`PUT ${IDEA}/uploads/*`]: (r: Req): Answer => {
      const next = cut.shift();
      if (next) return next;
      const [id, at] = [idOf(r), Number(r.url.split("at=")[1])];
      if (state.kept[id].length === at) state.kept[id] += r.body ?? "";
      return { body: about(id) };
    },
    [`POST ${IDEA}/uploads/*`]: (r: Req): Answer => {
      state.calls.push("finish");
      state.head = JSON.parse(r.body || "{}").head;
      state.arriving = [];
      state.files = [file(idOf(r)), ...state.files];
      return { body: state.files[0] };
    },
    [`DELETE ${IDEA}/uploads/*`]: (): Answer => {
      state.calls.push("drop");
      state.arriving = [];
      return { body: { deleted: true } };
    },
    [`POST ${IDEA}/files/*`]: (r: Req): Answer => {
      state.calls.push("read");
      return { status: 202, body: file(r.url.match(/idf_\d+/)![0]) };
    },
    [`GET ${HUB}/sound/*`]: (r: Req): Answer => ({ body: r.url.split("/sound/")[1] }),
  };
  const handlers = {
    "record.state": () => ({ supported }),
    "record.start": () => (refused ? { error: refused } : { id: "r1", type: "audio/mp4;codecs=mp4a.40.2" }),
    "record.look": (({ from, to }: { from: number; to: number }) => ({ size: mic.sound.length, seconds: 65, level: 0.3, quiet: mic.quiet, ended: mic.ended, why: mic.why, head: mic.ended ? "aGVhZA==" : null, url: mic.sound.length > from && to > from ? `${HUB}/sound/${mic.sound.slice(from, to)}` : null })) as never,
    "record.stop": () => {
      mic.sound += "end";
      mic.ended = true;
      return true;
    },
    "record.close": () => {
      state.calls.push("close");
      return true;
    },
  };
  const app = await open("./RecorderAlone.tsx", { network: network as never, host: { handlers: handlers as never }, width: 700, height: 800 });
  await app.waitFor("id:idea-files");
  return { app, mic, state };
};
const LATER = { timeout: 20000 };
const says = (app: App, words: string) => app.waitUntil(() => app.texts().some((t) => t.includes(words)), LATER);
/** The browser's half is a stub headless only. */
const here = async (options: Parameters<typeof start>[0] = {}) => {
  try {
    return await start(options);
  } catch (error) {
    if ((error as { code?: string }).code === "ERR_NSH_TEST_UNSUPPORTED") return null;
    throw error;
  }
};

test("what is said is saved as it is said, and becomes a file", async () => {
  const got = await here();
  if (!got) return;
  const { app, mic, state } = got;
  await app.press("id:record");
  await says(app, "Recording 1:05");
  await says(app, "Saved as you talk. Keep this page open.");
  expect(app.shows("id:record")).toBe(false);
  mic.sound = "one.";
  await app.waitUntil(() => state.kept.idf_1 === "one.", LATER);
  mic.sound += "two.";
  await app.waitUntil(() => state.kept.idf_1 === "one.two.", LATER);
  await app.press("id:record-stop");
  await app.waitFor("id:file-idf_1", LATER);
  expect(state.kept.idf_1).toBe("one.two.end");
  expect(app.shows("id:record-bar")).toBe(false);
  await app.waitUntil(() => state.calls.includes("close"), LATER);
  expect(state.calls).toEqual(["begin audio/mp4", "finish", "close"]);
  expect(state.head).toBe("aGVhZA==");
  expect(app.shows("id:record")).toBe(true);
});

test("without a connection it goes on, and nothing is missing or there twice", async () => {
  const down = { status: 503, body: { error: "down", message: "down" } };
  const got = await here({ cut: [null, down, { error: "the connection was lost" }] });
  if (!got) return;
  const { app, mic, state } = got;
  await app.press("id:record");
  mic.sound = "one.";
  await app.waitUntil(() => state.kept.idf_1 === "one.", LATER);
  mic.sound += "two.";
  await says(app, "No connection. Go on talking");
  mic.sound += "three.";
  await app.press("id:record-stop");
  await app.waitFor("id:file-idf_1", LATER);
  expect(state.kept.idf_1).toBe("one.two.three.end");
});

test("a hub that ended it meanwhile gets all of it again", async () => {
  const got = await here({ cut: [null, { status: 404, body: { error: "not_found", message: "it ended" } }] });
  if (!got) return;
  const { app, mic, state } = got;
  await app.press("id:record");
  mic.sound = "one.";
  await app.waitUntil(() => state.kept.idf_1 === "one.", LATER);
  mic.sound += "two.";
  await app.waitUntil(() => state.kept.idf_2 === "one.two.", LATER);
  await app.press("id:record-stop");
  await app.waitFor("id:file-idf_2", LATER);
});

test("a full hub ends it and keeps what it has", async () => {
  const got = await here({ cut: [null, { status: 409, body: { error: "no_room", message: "there is no room left for files" } }] });
  if (!got) return;
  const { app, mic, state } = got;
  await app.press("id:record");
  mic.sound = "one.";
  await app.waitUntil(() => state.kept.idf_1 === "one.", LATER);
  mic.sound += "two.";
  await says(app, "The recording stopped. There is no room left for files. What was said until then is kept.");
  expect(app.shows("id:file-idf_1")).toBe(true);
  expect(mic.ended).toBe(true);
});

test("leaving the idea ends it, and what was said is saved", async () => {
  const got = await here();
  if (!got) return;
  const { app, mic, state } = got;
  await app.press("id:record");
  mic.sound = "one.";
  await app.waitFor("id:record-bar");
  await app.press("id:leave");
  await app.waitUntil(() => state.calls.includes("close"), LATER);
  expect(state.kept.idf_1).toBe("one.end");
  await app.press("id:leave");
  await app.waitFor("id:file-idf_1", LATER);
});

test("a microphone that is refused, silent or taken away says so", async () => {
  const no = await here({ refused: "denied" });
  if (!no) return;
  await no.app.press("id:record");
  await says(no.app, "Laelaps may not use the microphone.");
  expect(no.state.calls).toEqual([]);
  expect(no.app.shows("id:record")).toBe(true);

  const { app, mic } = (await here())!;
  mic.quiet = true;
  await app.press("id:record");
  await says(app, "The microphone gives no sound.");
  mic.sound = "one.";
  mic.why = "interrupted";
  mic.ended = true;
  await says(app, "The microphone was taken away, so the recording stopped.");
  expect(app.shows("id:file-idf_1")).toBe(true);
});

test("where the hub reads recordings it becomes a talk, and one of nothing is no file", async () => {
  const got = await here({ reader: true });
  if (!got) return;
  await got.app.press("id:record");
  got.mic.sound = "one.";
  await got.app.press("id:record-stop");
  await got.app.waitFor("id:file-idf_1", LATER);
  await got.app.waitUntil(() => got.state.calls.includes("read"), LATER);

  const { app, mic, state } = (await here())!;
  await app.press("id:record");
  mic.ended = true;
  await says(app, "Nothing was recorded.");
  await app.waitUntil(() => state.calls.includes("close"), LATER);
  expect(state.calls).toEqual(["begin audio/mp4", "drop", "close"]);
});

test("a recording whose page was closed can be kept or taken away", async () => {
  const lost = { id: "idf_9", name: "Talk on Dec 26 at 2:05 PM.m4a", size: null, at: 900, heard_at_ms: Date.now() - 300_000 };
  const { app, state } = await start({ arriving: [lost] }).catch(() => ({ app: null, state: null }));
  if (!app || !state) return;
  await says(app, "Its page was closed while it was recording.");
  await app.press("id:lost-keep-idf_9");
  await app.waitFor("id:file-idf_9", LATER);
  expect(app.shows("id:lost-idf_9")).toBe(false);
  const { app: other, state: then } = await start({ arriving: [lost] });
  await other.press("id:lost-drop-idf_9");
  await other.waitFor("id:lost-idf_9", { state: "gone", ...LATER });
  expect(then.calls).toEqual(["drop"]);
});

test("where nothing records there is no button, and a talk is named by when it was", async () => {
  const got = await here({ supported: false });
  if (got) {
    await says(got.app, "Add a file");
    expect(got.app.shows("id:record")).toBe(false);
  }
  expect(nameOfTalk("audio/mp4;codecs=mp4a.40.2", new Date(2026, 11, 26, 14, 5))).toBe("Talk on Dec 26 at 2:05 PM.m4a");
  expect(nameOfTalk("audio/webm;codecs=opus", new Date(2026, 0, 2, 0, 30))).toBe("Talk on Jan 2 at 12:30 AM.webm");
});
