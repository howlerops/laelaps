// The files on an idea (client-api.md §5.21, IDEA-010) against a stub hub: added, played, opened, and
// what a person reads when one does not get there.
import { expect, open, test } from "nsh/test";
import { about, clock, sizeText, typeOf } from "../ideaFiles";

const HUB = "https://hub.test";
const FILES = `${HUB}/v1/ideas/id_1/files`;
const BO = { id: "u2", name: "Bo" };
type Req = { method: string; url: string; body?: string | null; headers?: Record<string, string> };
type Stub = { status?: number; body?: unknown };

const file = (n: number, name: string, mime_type: string, size = 1200) => ({ id: `idf_${n}`, idea_id: "id_1", name, mime_type, size, by: BO, created_at_ms: Date.now() - 120_000, url: `${FILES}/idf_${n}/content?exp=1&sig=a` });
/** `answers` are what the hub says to each file sent, in order; past them it keeps the file. */
const start = async (files: ReturnType<typeof file>[], answers: Stub[] = []) => {
  const sent: Req[] = [];
  let deleted: (ReturnType<typeof file> & { deleted: unknown })[] = [];
  /** What is done to one file: deleted, for good, or brought back. */
  const change = (r: Req): Stub => {
    sent.push(r);
    const next = answers.shift();
    if (next) return next;
    const id = r.url.match(/files\/(idf_\d+)/)![1];
    const [there, gone] = [files.find((f) => f.id === id), deleted.find((f) => f.id === id)];
    if (there) files.splice(files.indexOf(there), 1);
    deleted = deleted.filter((f) => f.id !== id);
    if (r.method === "POST" && gone) files.unshift({ ...gone });
    if (r.method === "DELETE" && !r.url.endsWith("?for_good=1")) deleted.push({ ...there!, deleted: { by: BO, at_ms: Date.now() - 1000, gone_at_ms: Date.now() + 30 * 86_400_000 - 1000 } });
    return { body: { id, deleted: true } };
  };
  const keep = (r: Req): Stub => {
    sent.push(r);
    const next = answers.shift();
    if (next) return next;
    const made = file(files.length + 1, decodeURIComponent(r.url.split("name=")[1]), r.headers?.["content-type"] ?? "");
    files.unshift(made);
    return { status: 201, body: made };
  };
  const network = { [`GET ${FILES}`]: () => ({ body: { files, deleted } }), [`POST ${FILES}?name=*`]: keep, [`DELETE ${FILES}/*`]: change, [`POST ${FILES}/*`]: change };
  const app = await open("./IdeaFilesAlone.tsx", { network: network as never, width: 700, height: 800 });
  await app.waitFor("id:idea-add");
  return { app, sent };
};
/** From the page's one Add button. */
const add = async (app: Awaited<ReturnType<typeof open>>, id: string) => {
  await app.waitFor("id:idea-add");
  await app.press("id:idea-add");
  await app.waitFor(id);
  await app.press(id);
};
const says = (app: Awaited<ReturnType<typeof open>>, words: string) => app.waitUntil(() => app.texts().some((t) => t.includes(words)));
/** Files are picked and sounds play headless only: with `--target tui` or `web` a test ends here. */
const headless = (app: Awaited<ReturnType<typeof open>>): boolean => {
  try {
    app.audio();
    return true;
  } catch (error) {
    if ((error as { code?: string }).code === "ERR_NSH_TEST_UNSUPPORTED") return false;
    throw error;
  }
};

test("files are added with their own type, one after the other", async () => {
  const { app, sent } = await start([]);
  // Nothing is here yet, so the section takes no room.
  expect(app.shows("id:idea-files")).toBe(false);
  if (!headless(app)) return;
  app.onPick(() => [
    { name: "New Recording 12.m4a", type: "audio/x-m4a", data: new Uint8Array([1, 2, 3]) },
    { name: "plan é.pdf", type: "application/pdf", data: new Uint8Array([4]) },
  ]);
  await add(app, "id:file-add");
  await app.waitFor("id:file-idf_2");
  expect(app.texts().some((t) => t.includes("New Recording 12.m4a"))).toBe(true);
  expect(app.shows("id:sending-plan é.pdf")).toBe(false);
  expect(sent.map((r) => r.headers?.["content-type"])).toEqual(["audio/mp4", "application/pdf"]);
  expect(sent.map((r) => r.headers?.authorization)).toEqual(["Bearer t", "Bearer t"]);
  expect(sent[0].headers?.["idempotency-key"] === sent[1].headers?.["idempotency-key"]).toBe(false);
});

test("one that did not get there says why, and is sent again under the same key", async () => {
  const { app, sent } = await start([], [{ status: 503, body: { error: "down", message: "down" } }, { status: 409, body: { error: "no_room", message: "there is no room left for files; all ideas together hold 5 GB" } }]);
  if (!headless(app)) return;
  app.onPick(() => [{ name: "a.pdf", type: "application/pdf", data: new Uint8Array([1]) }]);
  await add(app, "id:file-add");
  await says(app, "That didn't go through (503).");
  await app.press("id:again-a.pdf");
  await says(app, "There is no room left for files; all ideas together hold 5 GB.");
  await app.press("id:again-a.pdf");
  await app.waitFor("id:file-idf_1");
  expect(app.shows("id:sending-a.pdf")).toBe(false);
  expect(new Set(sent.map((r) => r.headers?.["idempotency-key"])).size).toBe(1);
});

test("a name is cut between letters, and one that came too late is sent as a new file", async () => {
  const { app, sent } = await start([], [{ status: 409, body: { error: "file_not_added", message: "too late" } }]);
  if (!headless(app)) return;
  app.onPick(() => [{ name: `${"a".repeat(254)}😀.txt`, type: "text/plain", data: new Uint8Array([1]) }]);
  await add(app, "id:file-add");
  await says(app, "That took too long.");
  const name = `${"a".repeat(254)}😀`;
  await app.press(`id:again-${name}`);
  await app.waitFor("id:file-idf_1");
  expect(decodeURIComponent(sent[1].url.split("name=")[1])).toBe(name);
  expect(sent[0].headers?.["idempotency-key"] === sent[1].headers?.["idempotency-key"]).toBe(false);
});

test("an empty file is never sent, and can be taken away", async () => {
  const { app, sent } = await start([]);
  if (!headless(app)) return;
  app.onPick(() => [{ name: "talk.wav", type: "audio/wav", data: new Uint8Array(0) }]);
  await add(app, "id:file-add");
  await says(app, "This file is empty.");
  expect(app.shows("id:again-talk.wav")).toBe(false);
  await app.press("id:drop-talk.wav");
  expect(app.shows("id:sending-talk.wav")).toBe(false);
  expect(sent.length).toBe(0);
});

test("a voice memo plays where it is, and anything opens by its link", async () => {
  const { app } = await start([file(1, "Walk.m4a", "audio/mp4"), file(2, "plan.pdf", "application/pdf")]);
  await app.press("id:file-open-idf_2");
  expect(app.openedUrls()).toEqual([`${FILES}/idf_2/content?exp=1&sig=a`]);
  if (!headless(app)) return;
  await app.waitFor("id:file-play-idf_1");
  expect(app.shows("id:file-play-idf_2")).toBe(false);
  expect(app.shows("id:file-seek-idf_1")).toBe(false);
  await app.press("id:file-play-idf_1");
  await app.waitFor("id:file-seek-idf_1");
  expect(app.audio().some((c) => c.command === "open" && c.src.endsWith("/idf_1/content?exp=1&sig=a"))).toBe(true);
  await says(app, "Pause");
  await app.press("id:file-play-idf_1");
  await says(app, "Play");
  await app.press("id:file-play-idf_1");
  await app.endAudio();
  await says(app, "Play");
});

test("types, sizes and times read well", () => {
  expect(typeOf("memo.M4A", "")).toBe("audio/mp4");
  expect(typeOf("memo.m4a", "audio/mpeg")).toBe("audio/mpeg");
  expect(typeOf("notes", "")).toBe("application/octet-stream");
  expect([sizeText(12), sizeText(130_000), sizeText(3_600_000), sizeText(20 * 1024 * 1024)]).toEqual(["12 bytes", "127 KB", "3.4 MB", "20 MB"]);
  expect(about({ mime_type: "image/png", size: 2048 })).toBe("Photo, 2 KB");
  expect([clock(65.9), clock(0), clock(3723), clock(Number.NaN)]).toEqual(["1:05", "0:00", "1:02:03", ""]);
});

test("a deleted file comes back from Recently deleted, or goes for good after a second question", async () => {
  const { app, sent } = await start([file(1, "notes.pdf", "application/pdf")]);
  await app.press("id:file-delete-idf_1");
  await app.waitFor("id:file-idf_1", { state: "gone" });
  await says(app, "notes.pdf is deleted. You can bring it back for 30 days, under Recently deleted.");
  await app.press("id:deleted-files");
  await says(app, "Bo deleted it just now. Kept for 30 more days.");
  await app.press("id:restore-idf_1");
  await app.waitFor("id:file-idf_1");
  await app.waitFor("id:deleted-files", { state: "gone" });

  await app.press("id:file-delete-idf_1");
  await app.press("id:purge-idf_1");
  await says(app, '"notes.pdf" is gone for everyone at once, and nobody can bring it back.');
  await app.press("id:purge-file-no");
  expect(sent.map((r) => r.method)).toEqual(["DELETE", "POST", "DELETE"]);
  await app.press("id:purge-idf_1");
  await app.press("id:purge-file-yes");
  await app.waitFor("id:gone-idf_1", { state: "gone" });
  expect(sent.at(-1)!.url).toBe(`${FILES}/idf_1?for_good=1`);
  expect(app.shows("id:deleted-files")).toBe(false);
});

test("a delete or a return that is refused says why, and changes nothing", async () => {
  const { app } = await start([file(1, "notes.pdf", "application/pdf")], [{ status: 403, body: { error: "forbidden", message: "no" } }]);
  await app.press("id:file-delete-idf_1");
  await says(app, "You can read this, but not change it.");
  expect(app.shows("id:file-idf_1")).toBe(true);
  const { app: other } = await start([file(1, "notes.pdf", "application/pdf")], [undefined as never, { status: 409, body: { error: "no_room", message: "an idea holds at most 200 files" } }]);
  await other.press("id:file-delete-idf_1");
  await other.press("id:deleted-files");
  await other.press("id:restore-idf_1");
  await says(other, "This idea has as many files as it can hold. Delete another one first.");
});
