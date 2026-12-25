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
  const keep = (r: Req): Stub => {
    sent.push(r);
    const next = answers.shift();
    if (next) return next;
    const made = file(files.length + 1, decodeURIComponent(r.url.split("name=")[1]), r.headers?.["content-type"] ?? "");
    files.unshift(made);
    return { status: 201, body: made };
  };
  const network = { [`GET ${FILES}`]: () => ({ body: { files } }), [`POST ${FILES}?name=*`]: keep };
  const app = await open("./IdeaFilesAlone.tsx", { network: network as never, width: 700, height: 800 });
  await app.waitFor("id:idea-files");
  return { app, sent };
};
const says = (app: Awaited<ReturnType<typeof open>>, words: string) => app.waitUntil(() => app.texts().some((t) => t.includes(words)));

test("files are added with their own type, one after the other", async () => {
  const { app, sent } = await start([]);
  await says(app, "A voice memo, a PDF or a photo");
  app.onPick(() => [
    { name: "New Recording 12.m4a", type: "audio/x-m4a", data: new Uint8Array([1, 2, 3]) },
    { name: "plan é.pdf", type: "application/pdf", data: new Uint8Array([4]) },
  ]);
  await app.press("id:file-add");
  await app.waitFor("id:file-idf_2");
  expect(app.texts().some((t) => t.includes("New Recording 12.m4a"))).toBe(true);
  expect(app.shows("id:sending-plan é.pdf")).toBe(false);
  expect(sent.map((r) => r.headers?.["content-type"])).toEqual(["audio/mp4", "application/pdf"]);
  expect(sent.map((r) => r.headers?.authorization)).toEqual(["Bearer t", "Bearer t"]);
  expect(sent[0].headers?.["idempotency-key"] === sent[1].headers?.["idempotency-key"]).toBe(false);
});

test("one that did not get there says why, and is sent again under the same key", async () => {
  const { app, sent } = await start([], [{ status: 503, body: { error: "down", message: "down" } }, { status: 409, body: { error: "no_room", message: "there is no room left for files; all ideas together hold 5 GB" } }]);
  app.onPick(() => [{ name: "a.pdf", type: "application/pdf", data: new Uint8Array([1]) }]);
  await app.press("id:file-add");
  await says(app, "That didn't go through (503).");
  await app.press("id:again-a.pdf");
  await says(app, "There is no room left for files; all ideas together hold 5 GB.");
  await app.press("id:again-a.pdf");
  await app.waitFor("id:file-idf_1");
  expect(app.shows("id:sending-a.pdf")).toBe(false);
  expect(new Set(sent.map((r) => r.headers?.["idempotency-key"])).size).toBe(1);
});

test("a file over 20 MB is never sent, and can be taken away", async () => {
  const { app, sent } = await start([]);
  app.onPick(() => [{ name: "talk.wav", type: "audio/wav", data: new Uint8Array(20 * 1024 * 1024 + 1) }]);
  await app.press("id:file-add");
  await says(app, "This file is over 20 MB.");
  expect(app.shows("id:again-talk.wav")).toBe(false);
  await app.press("id:drop-talk.wav");
  expect(app.shows("id:sending-talk.wav")).toBe(false);
  expect(sent.length).toBe(0);
});

test("a voice memo plays where it is, and anything opens by its link", async () => {
  const { app } = await start([file(1, "Walk.m4a", "audio/mp4"), file(2, "plan.pdf", "application/pdf")]);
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
  await app.press("id:file-open-idf_2");
  expect(app.openedUrls()).toEqual([`${FILES}/idf_2/content?exp=1&sig=a`]);
});

test("types, sizes and times read well", () => {
  expect(typeOf("memo.M4A", "")).toBe("audio/mp4");
  expect(typeOf("memo.m4a", "audio/mpeg")).toBe("audio/mpeg");
  expect(typeOf("notes", "")).toBe("application/octet-stream");
  expect([sizeText(12), sizeText(130_000), sizeText(3_600_000), sizeText(20 * 1024 * 1024)]).toEqual(["12 bytes", "127 KB", "3.4 MB", "20 MB"]);
  expect(about({ mime_type: "image/png", size: 2048 })).toBe("Photo, 2 KB");
  expect([clock(65.9), clock(0), clock(3723), clock(Number.NaN)]).toEqual(["1:05", "0:00", "1:02:03", ""]);
});
