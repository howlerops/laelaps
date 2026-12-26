// The files of an idea (client-api.md §5.21, IDEA-010): adding them, and what a person reads about
// them (trash.ts deletes them and brings them back). They belong to the idea, not to a task, so nothing here goes through ui/attachments.ts.

import { signal } from "nsh";
import { MAX_BYTES, mimeOf } from "./attachments";
import { ApiError, request, session } from "./hub";
import { ideaFailure, newKey, type Person } from "./ideas";
import type { Gone } from "./trash";
import { type Arriving, carry, dropUpload, FILE_MAX, keyOf, partOf, type Picked, type Progress, readable, Stopped, Unreadable, WHOLE_MAX } from "./uploads";

/** A recording that is being turned into a talk (TALK-003), as far as `done_ms`; `why` says why it stopped. */
export type Reading = { state: "reading" | "failed" | "done"; done_ms: number; total_ms: number | null; why: string | null; talk_id: string | null };
/** A file; `url` opens it without a session, for 12 hours at the least. */
export type IdeaFile = { id: string; name: string; mime_type: string; size: number; by: Person; created_at_ms: number; url: string; reading?: Reading | null };
/** A file on its way, or one that did not get there; `key` lets it be sent again without a double. `talk`:
 * a recording whose words are wanted. `progress` and `id` are a large file's, which goes up in parts. */
export type Upload = { key: string; picked: Picked; talk?: boolean; error?: string; progress?: Progress; id?: string };

const at = (id: string) => `/v1/ideas/${encodeURIComponent(id)}/files`;

/** The files that are there, those that can still be brought back, whether this hub turns recordings into
 * text, and a person's own files that did not arrive yet. */
export type FileList = { files: IdeaFile[]; deleted: Gone[]; reader: boolean; arriving: Arriving[] };
export async function listFiles(id: string): Promise<FileList> {
  const answer = await request<Partial<FileList>>("GET", at(id));
  return { files: answer?.files ?? [], deleted: (answer?.deleted ?? []).map(({ id, name, deleted }) => ({ id, name, deleted })), reader: !!answer?.reader, arriving: answer?.arriving ?? [] };
}
/** Asks for the text of a recording, or tries again; the talk is there once it is read. */
export const readTalk = (id: string, file: string) => request<IdeaFile>("POST", `${at(id)}/${encodeURIComponent(file)}/read`);

/** Phones and older systems name some files by no type at all: what the name says counts then. */
const BY_NAME: Record<string, string> = { m4a: "audio/mp4", mp3: "audio/mpeg", wav: "audio/wav", mov: "video/quicktime", mp4: "video/mp4", pdf: "application/pdf", heic: "image/heic", jpg: "image/jpeg", jpeg: "image/jpeg", png: "image/png", txt: "text/plain", md: "text/plain" };
export function typeOf(name: string, type: string): string {
  const mime = mimeOf(type);
  const known = BY_NAME[name.toLowerCase().split(".").pop() ?? ""];
  // "audio/x-m4a" is what macOS and iOS call a voice memo, and what Chrome does not play by.
  return known && (mime === "application/octet-stream" || mime === "audio/x-m4a" || mime === "audio/m4a") ? known : mime;
}

/** Why a file of this size never goes up, or undefined. */
export const sizeProblem = (size: number): string | undefined => (size === 0 ? "This file is empty." : size > FILE_MAX ? "This file is over 500 MB." : undefined);

export function fileFailure(error: unknown): string {
  if (error instanceof Unreadable) return "This file can't be read any more. Add it again.";
  if (error instanceof ApiError) {
    if (error.status === 413) return "This file is over 500 MB.";
    if (error.code === "no_reader") return "Recordings can't be turned into text yet.";
    if (error.code === "no_room") return `${error.message[0].toUpperCase()}${error.message.slice(1)}.`;
    if (error.status === 403) return "You can read this idea, but not add to it.";
    if (error.status === 404) return ideaFailure(error);
    if (error.status > 0) return `That didn't go through (${error.status}).`;
  }
  return "No connection.";
}

/** What each idea's page is sending: a file goes on, and one that failed is still there to be sent again,
 * when the person looks at a talk meanwhile. */
const under = new Map<string, ReturnType<typeof uploads>>();
export function uploadsOf(id: string): ReturnType<typeof uploads> {
  const key = `${session()?.user?.id ?? ""} ${id}`;
  if (!under.has(key)) under.set(key, uploads(id));
  return under.get(key)!;
}

function uploads(id: string) {
  /** Called as each file arrives, while the page is there to show it. */
  let added: (file: IdeaFile) => void = () => {};
  const list = signal<Upload[]>([]);
  /** The files as they were last read, for the parts of the page that are not the list of them. */
  const files = signal<IdeaFile[] | null>(null);
  const reader = signal<boolean | null>(null);
  const drop = (key: string) => list.set(list().filter((u) => u.key !== key));
  const change = (key: string, next: Partial<Upload>) => list.set(list().map((u) => (u.key === key ? { ...u, ...next } : u)));
  const post = async (picked: Picked, type: string, key: string) =>
    request<IdeaFile>("POST", `${at(id)}?name=${encodeURIComponent(picked.name)}`, { file: { type, data: await partOf(picked, 0, picked.size) }, key });
  const send = async ({ key, picked, talk }: Upload) => {
    const type = typeOf(picked.name, picked.type);
    const there = () => list().some((u) => u.key === key);
    try {
      const file =
        picked.size <= WHOLE_MAX
          ? await post(picked, type, key)
          : await carry(id, picked, type, key, { begun: (upload) => change(key, { id: upload }), progress: (progress) => change(key, { progress }), stopped: () => !there() });
      added(file);
      drop(key);
      picked.close?.();
      // The file is there whatever comes of this, with a button to ask for its text.
      if (talk) added(await readTalk(id, file.id).catch(() => file));
    } catch (error) {
      if (error instanceof Stopped) return;
      // Too late for this key: the next try is a new file. A large one that lay for a day begins again.
      if (error instanceof ApiError && error.code === "file_not_added") change(key, { key: newKey(), error: "That took too long." });
      else if (error instanceof ApiError && error.status === 404 && picked.size > WHOLE_MAX) change(key, { error: "That took too long." });
      else change(key, { error: fileFailure(error) });
    }
  };
  return {
    list,
    files,
    reader,
    /** A recording made here is there. Where the hub reads recordings, it becomes a talk too. */
    async arrived(file: IdeaFile): Promise<void> {
      added(file);
      if (reader()) added(await readTalk(id, file.id).catch(() => file));
    },
    onAdded: (then: (file: IdeaFile) => void) => void (added = then),
    async add(picked: Picked[], talk = false): Promise<void> {
      let next = picked.map((p): Upload => {
        const named = { ...p, name: [...(p.name || "file")].slice(0, 255).join("") };
        const wrong = talk && !isRecording(typeOf(named.name, p.type)) ? "This is not a recording." : sizeProblem(p.size);
        return { key: p.size > WHOLE_MAX ? keyOf(named) : newKey(), picked: named, talk, error: wrong ?? (readable(p) ? undefined : "This file could not be read.") };
      });
      // A large file that is picked again takes the place of the try that failed; one on its way goes on.
      const busy = new Set(list().filter((u) => !u.error).map((u) => u.key));
      next = next.filter((u, n) => !busy.has(u.key) && next.findIndex((other) => other.key === u.key) === n);
      list.set([...list().filter((u) => !next.some((other) => other.key === u.key)), ...next]);
      // One after the other: a phone's connection carries one large file better than five.
      for (const upload of next) if (!upload.error && list().some((u) => u.key === upload.key)) await send(upload);
    },
    /** Whether sending it again could help. */
    again: (upload: Upload) => !!upload.error && readable(upload.picked) && !sizeProblem(upload.picked.size) && (!upload.talk || isRecording(typeOf(upload.picked.name, upload.picked.type))),
    async retry(upload: Upload): Promise<void> {
      change(upload.key, { error: undefined });
      await send(upload);
    },
    /** Takes it off the list, and what came of it off the hub. */
    async remove(upload: Upload): Promise<void> {
      drop(upload.key);
      upload.picked.close?.();
      if (upload.id) await dropUpload(id, upload.id).catch(() => {});
    },
  };
}

export type Kind = "sound" | "photo" | "video" | "pdf" | "file";
export const kindOf = (mime: string): Kind =>
  mime.startsWith("audio/") ? "sound" : mime.startsWith("video/") ? "video" : mime === "application/pdf" ? "pdf" : mime.startsWith("image/") ? "photo" : "file";
const WORDS: Record<Kind, string> = { sound: "Sound", photo: "Photo", video: "Video", pdf: "PDF", file: "File" };

/** Whether somebody may be heard in it. */
export const isRecording = (mime: string) => /^(audio|video)\//.test(mime);
/** How far a recording is read, in words: "12 of 40 minutes". */
export function readSoFar({ done_ms, total_ms }: Reading): string {
  const minutes = (ms: number) => Math.floor(ms / 60_000);
  if (total_ms !== null && minutes(total_ms) >= 2) return `Turning it into text: ${Math.min(minutes(done_ms), minutes(total_ms))} of ${minutes(total_ms)} minutes`;
  const so = minutes(done_ms);
  return so > 0 ? `Turning it into text: ${so} ${so === 1 ? "minute" : "minutes"} so far` : "Turning it into text";
}
/** Why a recording was not read to its end. */
const WHY: Record<string, string> = {
  unreadable: "This recording can't be opened. It may be damaged.",
  too_long: "This recording is over four hours long. Add it in shorter pieces.",
  too_big: "This recording is too large to read.",
  no_words: "No words were heard in this recording.",
  too_many: "This idea holds 200 talks, and that is the most. Delete one, then try again.",
  no_answer: "The computer that turns talks into text didn't answer.",
  refused: "The computer that turns talks into text doesn't accept this one. Its key has to be checked.",
};
export const whyNot = ({ why }: Reading) => WHY[why ?? ""] ?? "Something went wrong while it was read. What was read so far is kept.";

/** Whether Teumi can open it: words and pictures, up to 20 MB. The hub refuses the rest (`files.rs`). */
export const teumiReads = ({ mime_type, size }: Pick<IdeaFile, "mime_type" | "size">) => size <= MAX_BYTES && (mime_type.startsWith("text/") || /^(application\/(pdf|json)|image\/(png|jpeg|gif|webp))$/.test(mime_type));

/** "12 of 200 MB". */
export const soFar = (at: number, size: number) => `${Math.floor(at / 1024 / 1024)} of ${sizeText(size)}`;
/** What is said of a file on its way. */
export function sendingText({ error, picked, progress }: Upload): string {
  if (error) return error;
  if (!progress) return "Adding…";
  const far = soFar(progress.at, picked.size);
  return progress.waiting ? `No connection. This goes on by itself from ${far}.` : `Adding: ${far}`;
}

/** Whether a browser draws it small in the list: a photo that is not huge. */
export const thumbnail = (file: IdeaFile) => /^image\/(png|jpeg|gif|webp|avif)$/.test(file.mime_type) && file.size <= 8 * 1024 * 1024;

/** "3.4 MB", "120 KB". */
export function sizeText(size: number): string {
  if (size < 1024) return `${size} bytes`;
  const kb = size / 1024;
  if (kb < 1000) return `${Math.round(kb)} KB`;
  const mb = kb / 1024;
  return `${mb < 10 ? mb.toFixed(1) : Math.round(mb)} MB`;
}
/** "Sound, 3.4 MB". */
export const about = (file: Pick<IdeaFile, "mime_type" | "size">) => `${WORDS[kindOf(file.mime_type)]}, ${sizeText(file.size)}`;

/** "1:05" for 65 seconds, "1:02:03" past an hour. */
export function clock(seconds: number): string {
  if (!Number.isFinite(seconds)) return "";
  const all = Math.max(0, Math.floor(seconds));
  const two = (n: number) => String(n).padStart(2, "0");
  const [h, m, s] = [Math.floor(all / 3600), Math.floor(all / 60) % 60, all % 60];
  return h > 0 ? `${h}:${two(m)}:${two(s)}` : `${m}:${two(s)}`;
}
