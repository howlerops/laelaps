// A large file of an idea on its way (client-api.md §5.21, IDEA-017): it goes up a part at a time, and
// after a dropped connection it goes on from what the hub has. The hub says how far that is, so nothing
// is kept here: the same file, picked again a day later or after the page was closed, goes on too.

import { host, Picker, platform } from "nsh";
import { ApiError, request } from "./hub";
import type { IdeaFile } from "./ideaFiles";
import { newKey } from "./ideas";

/** The most one file holds (`files.rs`, FILE_MAX_BYTES). */
export const FILE_MAX = 500 * 1024 * 1024;
/** A file up to this size goes up in one request. */
export const WHOLE_MAX = 4 * 1024 * 1024;

/** What a person picked or dropped. `file` has its bytes; a browser's own file has `part`, which reads
 * some of them, so that a long film is never in memory as a whole. */
export type Picked = { name: string; type: string; size: number; file: Blob | null; part?: (from: number, to: number) => Promise<Blob>; changed?: number; close?: () => void };
/** How far a file is; `waiting` while there is no connection. */
export type Progress = { at: number; waiting: boolean };
/** A file of one's own that stopped, or is on its way from another page. `size` is null for a recording. */
export type Arriving = { id: string; name: string; size: number | null; at: number; heard_at_ms: number };
export type Begun = Arriving & { part_size: number; file: IdeaFile | null };

export const uploadAt = (idea: string, upload = "") => `/v1/ideas/${encodeURIComponent(idea)}/uploads${upload && `/${encodeURIComponent(upload)}`}`;

/** Asks for files. In a browser they stay the browser's. */
export async function pickFiles(): Promise<Picked[]> {
  if (platform.os === "web") {
    type Handle = { id: string; name: string; type: string; size: number; changed: number };
    const found = (await host.call("files.pick", {}, { timeout: 0 })) as Handle[] | null;
    if (found) {
      return found.map(({ id, ...about }) => ({
        ...about,
        file: null,
        part: async (from, to) => (await fetch((await host.call("files.part", { id, from, to })) as string)).blob(),
        close: () => host.post("files.close", { id }),
      }));
    }
  }
  const read = await Picker.pickFiles({ multiple: true, maxSize: FILE_MAX });
  return read.map(({ name, type, size, file }) => ({ name, type, size, file, changed: file?.lastModified }));
}

/** Some of a file's bytes. */
export async function partOf(picked: Picked, from: number, to: number): Promise<Blob> {
  const part = picked.part ? await picked.part(from, to).catch(() => null) : picked.file!.slice(from, to);
  if (part?.size !== to - from) throw new Unreadable();
  return part;
}
export const readable = (picked: Picked) => !!picked.file || !!picked.part;

/** The key a large file goes up under: the same for the same file, so that picking it again goes on. */
export function keyOf({ name, size, changed }: Picked): string {
  if (!changed) return newKey();
  let sum = 0x811c9dc5;
  for (const char of name) sum = Math.imul(sum ^ char.codePointAt(0)!, 0x01000193) >>> 0;
  return `file.${size}.${changed}.${sum.toString(36)}`;
}

/** How long to wait before each new try, in milliseconds. After the last one a person has to press. */
const WAITS = [1000, 2000, 5000, 10_000, 20_000, ...Array<number>(20).fill(30_000)];
/** A request without an answer for this long is given up: a phone that changed networks waits for ever. */
const PATIENCE_MS = 120_000;
const pause = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));
/** Whether another try can help: no answer at all, or a hub that is out of order. */
const passing = (error: unknown) => !(error instanceof Unreadable) && (!(error instanceof ApiError) || error.status >= 500 || error.status === 408 || error.status === 429);

/** How much to send at once, in bytes: less on a line that needs too long for it, and more again after. */
export function pace(most: number) {
  let now = most;
  return {
    /** Where bytes from `at` on end: at a part's end at most, for the hub to keep them as they are. */
    end: (at: number, all: number) => Math.min(at + now, at + most - (at % most), all),
    slower: () => void (now = Math.max(LEAST, Math.floor(now / 4))),
    took: (ms: number) => void (ms < PATIENCE_MS / 10 && (now = Math.min(most, now * 2))),
  };
}
const LEAST = 64 * 1024;

/** Tries `call` until it is answered. `stopped` ends the wait, and so does the last of `WAITS`, but for `ever`.
 * `slow` hears of a try that was given up for taking too long. */
export async function patient<T>(call: (signal: AbortSignal) => Promise<T>, waiting: (yes: boolean) => void, stopped: () => boolean, { ever = false, slow = () => {} } = {}): Promise<T> {
  for (let n = 0; ; n++) {
    const control = new AbortController();
    const timer = setTimeout(() => {
      slow();
      control.abort();
    }, PATIENCE_MS);
    try {
      const answer = await call(control.signal);
      if (n > 0) waiting(false);
      return answer;
    } catch (error) {
      if (!passing(error) || (n >= WAITS.length && !ever) || stopped()) throw error;
    } finally {
      clearTimeout(timer);
    }
    waiting(true);
    await pause(WAITS[Math.min(n, WAITS.length - 1)]);
    if (stopped()) throw new Stopped();
  }
}

/** The person took the file away while it was on its way. */
export class Stopped extends Error {}
/** The file on this device was moved or changed since it was picked. */
export class Unreadable extends Error {}

/** Sends a file in parts, from where the hub has it, and answers it once it is there. */
export async function carry(idea: string, picked: Picked, type: string, key: string, on: { begun: (id: string) => void; progress: (now: Progress) => void; stopped: () => boolean }): Promise<IdeaFile> {
  let reached = 0;
  const wait = (waiting: boolean) => on.progress({ at: reached, waiting });
  const ask = <T>(call: (signal: AbortSignal) => Promise<T>, slow?: () => void) => patient(call, wait, on.stopped, { slow });
  const from = (key: string) => ask((signal) => request<Begun>("POST", uploadAt(idea), { body: { name: picked.name, mime_type: type, size: picked.size }, key, signal }));
  const start = () =>
    from(key).catch((error) => {
      // Under this key the same file was here and was deleted: it is a new one now.
      if (!(error instanceof ApiError) || error.code !== "file_not_added") throw error;
      key = newKey();
      return from(key);
    });
  let begun = await start();
  let { id } = begun;
  const speed = pace(begun.part_size);
  on.begun(id);
  let lost = 0;
  while (!begun.file && begun.at < picked.size) {
    if (on.stopped()) throw new Stopped();
    reached = begun.at;
    wait(false);
    const from = begun.at;
    const began = Date.now();
    try {
      begun = await ask(async (signal) => {
        const data = await partOf(picked, from, speed.end(from, picked.size));
        return request<Begun>("PUT", `${uploadAt(idea, id)}?at=${from}`, { file: { type: "application/octet-stream", data }, signal });
      }, speed.slower);
      speed.took(Date.now() - began);
      if (begun.at > from) lost = 0;
    } catch (error) {
      // It ended on the hub: too old, or done from another page. Asking anew says which.
      if (!(error instanceof ApiError) || error.status !== 404 || ++lost > 2) throw error;
      begun = await start();
      id = begun.id;
      on.begun(id);
    }
  }
  return begun.file ?? ask((signal) => request<IdeaFile>("POST", `${uploadAt(idea, id)}/finish`, { signal }));
}

/** Takes away what came of a file whose rest is not wanted. */
export const dropUpload = (idea: string, id: string) => request("DELETE", uploadAt(idea, id));
