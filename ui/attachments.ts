// Files in a prompt (client-api.md §5.3, ported from web/src/composer.js): a picked file is checked
// (not empty, at most 20 MB), the hub is asked for a signed upload URL (`POST /v1/attachments`),
// the bytes are PUT there, and the `{type:"file"}` part the hub answered goes in the prompt.

import { Picker, signal } from "nsh";
import { ApiError, newId, request } from "./hub";

export const MAX_BYTES = 20 * 1024 * 1024;
/** Most files one task starts with (the hub's `launch::FILES_MAX`). */
export const MAX_FILES = 10;

export type FilePart = { type: "file"; name?: string; mime_type?: string; size?: number; url: string };
export type Attachment = {
  id: string;
  name: string;
  status: "uploading" | "ready" | "error";
  part?: FilePart;
  error?: string;
};

/** The `type/subtype` the hub accepts for a picked file. */
export function mimeOf(type: string | null | undefined): string {
  const mime = String(type ?? "").split(";")[0].trim().toLowerCase();
  return /^[a-z0-9.+-]{1,127}\/[a-z0-9.+-]{1,127}$/.test(mime) ? mime : "application/octet-stream";
}

/** Why a file of this size is refused before any upload, or null. */
export function sizeProblem(size: number): string | null {
  if (size === 0) return "This file is empty.";
  if (size > MAX_BYTES) return "This file is over 20 MB.";
  return null;
}

async function upload(name: string, type: string, size: number, body: Blob): Promise<FilePart> {
  const mime = mimeOf(type);
  const created = await request<{ upload_url: string; part: FilePart }>("POST", "/v1/attachments", {
    body: { name: name.slice(0, 255), mime_type: mime, size },
    key: true,
  });
  const put = await fetch(created.upload_url, { method: "PUT", headers: { "content-type": mime }, body });
  if (!put.ok) throw new Error(`The upload failed (${put.status}).`);
  return created.part;
}

/** The attachments one composer holds until its message is sent. */
export type Attachments = ReturnType<typeof attachments>;
export function attachments() {
  const list = signal<Attachment[]>([]);
  /** The picks still on their way up, for `settled`. */
  const running = new Set<Promise<void>>();
  const change = (id: string, fields: Partial<Attachment>) =>
    list.set(list().map((entry) => (entry.id === id ? { ...entry, ...fields } : entry)));

  async function uploadAll(picked: { name: string; type: string; size: number; file: Blob | null }[]) {
    // All are listed before the first goes up, so whoever looks now sees every one.
    const all = picked.map((file) => {
      const entry: Attachment = { id: newId("att"), name: file.name || "file", status: "uploading" };
      const problem = sizeProblem(file.size) ?? (file.file ? null : "This file is over 20 MB.");
      return { file, entry: problem ? ({ ...entry, status: "error", error: problem } as Attachment) : entry };
    });
    list.set([...list(), ...all.map((each) => each.entry)]);
    for (const { file, entry } of all) {
      // Refused, or taken off again meanwhile.
      if (entry.status === "error" || !file.file || !list().some((each) => each.id === entry.id)) continue;
      try {
        change(entry.id, { status: "ready", part: await upload(entry.name, file.type, file.size, file.file) });
      } catch (error) {
        const message =
          error instanceof ApiError
            ? `That didn't go through (${error.status}).`
            : error instanceof Error && error.name !== "TypeError"
              ? error.message
              : "No connection. Remove it and attach again.";
        change(entry.id, { status: "error", error: message });
      }
    }
  }

  function add(picked: { name: string; type: string; size: number; file: Blob | null }[]): Promise<void> {
    const work: Promise<void> = uploadAll(picked).finally(() => running.delete(work));
    running.add(work);
    return work;
  }
  const uploading = () => list().some((entry) => entry.status === "uploading");

  return {
    list,
    /** Files the app has the bytes of already: an idea's brief and its sketch (APP-002). */
    add,
    /** Files from the system's picker (the size limit read natively: larger ones come unread). */
    async pickFiles(): Promise<string | null> {
      try {
        const picked = await Picker.pickFiles({ multiple: true, maxSize: MAX_BYTES });
        await add(picked.map((p) => ({ name: p.name, type: p.type, size: p.size, file: p.file })));
        return null;
      } catch {
        return "Attaching files is not available here.";
      }
    },
    /** A photo from the system's photo picker (the camera roll on a phone). */
    async pickPhoto(): Promise<string | null> {
      try {
        const picked = await Picker.pickImages({ multiple: false });
        await add(picked.map((p) => ({ name: p.file.name, type: p.file.type, size: p.file.size, file: p.file })));
        return null;
      } catch {
        return "Attaching photos is not available here.";
      }
    },
    remove(id: string) {
      list.set(list().filter((entry) => entry.id !== id));
    },
    uploading,
    /** Resolves once nothing here is still uploading: each file is ready or says why not. */
    async settled(): Promise<void> {
      while (uploading() && running.size > 0) await Promise.race(running);
    },
    /** The files that did not make it. */
    failed: () => list().filter((entry) => entry.status === "error"),
    /** Puts back files that were uploaded before (a form kept over a trip to GitHub). */
    restore(parts: FilePart[]) {
      list.set(parts.map((part) => ({ id: newId("att"), name: part.name || "file", status: "ready", part })));
    },
    ready: () => list().filter((entry) => entry.status === "ready" && entry.part).map((entry) => entry.part as FilePart),
    /** After a send: the ones sent leave; failed ones stay so the person sees why. */
    sent() {
      list.set(list().filter((entry) => entry.status === "error"));
    },
  };
}
