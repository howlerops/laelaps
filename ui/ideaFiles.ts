// The files of an idea (client-api.md §5.21, IDEA-010): adding them, and what a person reads about
// them (trash.ts deletes them and brings them back). They belong to the idea, not to a task, so nothing here goes through ui/attachments.ts.

import { signal } from "nsh";
import { mimeOf, sizeProblem } from "./attachments";
import { ApiError, request, session } from "./hub";
import { ideaFailure, newKey, type Person } from "./ideas";
import type { Gone } from "./trash";

/** A file; `url` opens it without a session, for 12 hours at the least. */
export type IdeaFile = { id: string; name: string; mime_type: string; size: number; by: Person; created_at_ms: number; url: string };
/** What a person picked or dropped, with its bytes unless it was too large to read. */
export type Picked = { name: string; type: string; size: number; file: Blob | null };
/** A file on its way, or one that did not get there; `key` lets it be sent again without a double. */
export type Upload = { key: string; picked: Picked; error?: string };

const at = (id: string) => `/v1/ideas/${encodeURIComponent(id)}/files`;

/** The files that are there, and those that can still be brought back. */
export type FileList = { files: IdeaFile[]; deleted: Gone[] };
export async function listFiles(id: string): Promise<FileList> {
  const answer = await request<Partial<FileList>>("GET", at(id));
  return { files: answer?.files ?? [], deleted: (answer?.deleted ?? []).map(({ id, name, deleted }) => ({ id, name, deleted })) };
}

/** Phones and older systems name some files by no type at all: what the name says counts then. */
const BY_NAME: Record<string, string> = { m4a: "audio/mp4", mp3: "audio/mpeg", wav: "audio/wav", mov: "video/quicktime", mp4: "video/mp4", pdf: "application/pdf", heic: "image/heic", jpg: "image/jpeg", jpeg: "image/jpeg", png: "image/png", txt: "text/plain", md: "text/plain" };
export function typeOf(name: string, type: string): string {
  const mime = mimeOf(type);
  const known = BY_NAME[name.toLowerCase().split(".").pop() ?? ""];
  // "audio/x-m4a" is what macOS and iOS call a voice memo, and what Chrome does not play by.
  return known && (mime === "application/octet-stream" || mime === "audio/x-m4a" || mime === "audio/m4a") ? known : mime;
}

function failure(error: unknown): string {
  if (error instanceof ApiError) {
    if (error.status === 413) return "This file is over 20 MB.";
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
  const drop = (key: string) => list.set(list().filter((u) => u.key !== key));
  const change = (key: string, error?: string) => list.set(list().map((u) => (u.key === key ? { ...u, error } : u)));
  const send = async ({ key, picked }: Upload) => {
    const type = typeOf(picked.name, picked.type);
    try {
      const file = await request<IdeaFile>("POST", `${at(id)}?name=${encodeURIComponent(picked.name)}`, { file: { type, data: picked.file! }, key });
      added(file);
      drop(key);
    } catch (error) {
      // Too late for this key: the next try is a new file.
      if (error instanceof ApiError && error.code === "file_not_added") list.set(list().map((u) => (u.key === key ? { ...u, key: newKey(), error: "That took too long." } : u)));
      else change(key, failure(error));
    }
  };
  return {
    list,
    onAdded: (then: (file: IdeaFile) => void) => void (added = then),
    async add(picked: Picked[]): Promise<void> {
      const next = picked.map((p): Upload => {
        const named = { ...p, name: [...(p.name || "file")].slice(0, 255).join("") };
        return { key: newKey(), picked: named, error: sizeProblem(p.size) ?? (p.file ? undefined : "This file could not be read.") };
      });
      list.set([...list(), ...next]);
      // One after the other: a phone's connection carries one 20 MB file better than five.
      for (const upload of next) if (!upload.error) await send(upload);
    },
    /** Whether sending it again could help. */
    again: (upload: Upload) => !!upload.error && !!upload.picked.file && !sizeProblem(upload.picked.size),
    async retry(upload: Upload): Promise<void> {
      change(upload.key);
      await send(upload);
    },
    drop,
  };
}

export type Kind = "sound" | "photo" | "video" | "pdf" | "file";
export const kindOf = (mime: string): Kind =>
  mime.startsWith("audio/") ? "sound" : mime.startsWith("video/") ? "video" : mime === "application/pdf" ? "pdf" : mime.startsWith("image/") ? "photo" : "file";
const WORDS: Record<Kind, string> = { sound: "Sound", photo: "Photo", video: "Video", pdf: "PDF", file: "File" };

/** Whether Teumi can open it: words and pictures. The hub refuses the rest (`files.rs`, agent_reads). */
export const teumiReads = (mime: string) => mime.startsWith("text/") || /^(application\/(pdf|json)|image\/(png|jpeg|gif|webp))$/.test(mime);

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
