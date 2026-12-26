// A talk recorded on an idea's page (client-api.md §5.21, IDEA-018). Its sound goes to the hub as somebody
// talks, so a page that closes loses the last seconds and no more. The browser records (ui/web-host.js);
// where there is none (the terminal, a phone's own app) nothing of this is offered.

import { host, signal, untracked } from "nsh";
import { ApiError, request } from "./hub";
import { fileFailure, type IdeaFile, uploadsOf } from "./ideaFiles";
import { newKey, talkTitle } from "./ideas";
import { type Begun, patient, uploadAt } from "./uploads";

/** What the page shows of the recording. `level` is how loud it is, 0 to 1; `quiet`: the browser gets no
 * sound; `waiting`: no connection, and the sound is kept here meanwhile. */
export type Recording = { idea: string; state: "on" | "saving"; seconds: number; level: number | null; quiet: boolean; waiting: boolean };
type Look = { size: number; seconds: number; level: number | null; quiet: boolean; ended: boolean; why: string | null; url: string | null; head?: string | null };

/** The one recording of this page, or null. */
export const recording = signal<Recording | null>(null);
/** What to say about the last one, on the idea's page it was for. */
export const recorderNote = signal<{ idea: string; text: string }>({ idea: "", text: "" });
/** Whether this browser records; null until it said so. */
export const records = signal<boolean | null>(null);
export async function askRecorder(): Promise<void> {
  if (untracked(records) !== null) return;
  const said = (await host.call("record.state", {}).catch(() => null)) as { supported?: boolean } | null;
  records.set(!!said?.supported);
}

const REFUSED: Record<string, string> = {
  denied: "Laelaps may not use the microphone. Allow it in your browser's settings for this site, then press Record again.",
  none: "No microphone was found.",
  busy: "Another app or page is using the microphone. Close it there, then press Record again.",
};
const CUT: Record<string, string> = { interrupted: "The microphone was taken away, so the recording stopped. What was said until then is saved." };
const LOOK_MS = 400;
const pause = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));
const two = (n: number) => String(n).padStart(2, "0");

/** "Talk on Dec 26 at 2:05 PM.m4a". */
export function nameOfTalk(type: string, now = new Date()): string {
  const hour = now.getHours();
  const kind = type.includes("webm") ? "webm" : type.includes("ogg") ? "ogg" : "m4a";
  return `${talkTitle(now)} at ${hour % 12 || 12}:${two(now.getMinutes())} ${hour < 12 ? "AM" : "PM"}.${kind}`;
}

const show = (next: Partial<Recording>) => {
  const now = untracked(recording);
  if (now) recording.set({ ...now, ...next });
};

/** Asks for the microphone and records until [`stopRecording`]. */
export async function startRecording(idea: string): Promise<void> {
  if (untracked(recording)) return;
  recorderNote.set({ idea, text: "" });
  const got = (await host.call("record.start", {}, { timeout: 0 }).catch(() => ({ error: "failed" }))) as { id: string; type: string; error?: undefined } | { error: string };
  if (got.error !== undefined) return recorderNote.set({ idea, text: REFUSED[got.error] ?? "This browser could not start recording." });
  recording.set({ idea, state: "on", seconds: 0, level: 0, quiet: false, waiting: false });
  stop = async () => {
    show({ state: "saving" });
    await host.call("record.stop", { id: got.id }, { timeout: 0 });
  };
  const watch = setInterval(async () => {
    const now = await look(got.id, Number.MAX_SAFE_INTEGER).catch(() => null);
    if (now) show({ seconds: now.seconds, level: now.level, quiet: now.quiet, ...(now.ended && { state: "saving" as const }) });
  }, LOOK_MS);
  let text = "";
  try {
    const { file, why } = await save(idea, got.id, nameOfTalk(got.type), got.type.split(";")[0]);
    text = CUT[why ?? ""] ?? "";
    if (file) await uploadsOf(idea).arrived(file);
    else text = "Nothing was recorded.";
  } catch (error) {
    await stop().catch(() => {});
    text = `The recording stopped. ${fileFailure(error)} What was said until then is kept.`;
  }
  clearInterval(watch);
  recording.set(null);
  recorderNote.set({ idea, text });
  await host.call("record.close", { id: got.id }, { timeout: 0 }).catch(() => {});
}

let stop: () => Promise<void> = async () => {};
/** Ends the recording. It is a file on its idea once its last seconds are saved. */
export const stopRecording = () => void (untracked(recording)?.state === "on" && stop().catch(() => {}));

const look = (id: string, from: number, to = from) => host.call("record.look", { id, from, to }) as Promise<Look>;

/** Sends what there is, and then what comes, until the recording ended and all of it is there. */
async function save(idea: string, id: string, name: string, type: string): Promise<{ file: IdeaFile | null; why: string | null }> {
  // As long as the page is open somebody may be talking: it tries for ever.
  const ask = <T>(call: (signal: AbortSignal) => Promise<T>) => patient(call, (waiting) => show({ waiting }), () => false, true);
  const begin = () => {
    const key = newKey();
    return ask((signal) => request<Begun>("POST", uploadAt(idea), { body: { name, mime_type: type }, key, signal }));
  };
  let upload = await begin();
  for (;;) {
    const now = await look(id, upload.at, upload.at + upload.part_size - (upload.at % upload.part_size));
    if (now.url) {
      const data = await (await fetch(now.url)).blob();
      const { id: there, at } = upload;
      try {
        upload = await ask((signal) => request<Begun>("PUT", `${uploadAt(idea, there)}?at=${at}`, { file: { type: "application/octet-stream", data }, signal }));
      } catch (error) {
        // It lay so long without a connection that the hub ended it. All of it is still here.
        if (error instanceof ApiError && error.status === 404 && at > 0) upload = await begin();
        else throw await kept(idea, upload, error);
      }
      continue;
    }
    if (now.ended) {
      if (now.size === 0) {
        await request("DELETE", uploadAt(idea, upload.id)).catch(() => {});
        return { file: null, why: now.why };
      }
      const done = upload.id;
      // How long it is and where to jump in it: the browser knows only now, and it belongs at the front.
      const body = now.head ? { head: now.head } : undefined;
      return { file: await ask((signal) => request<IdeaFile>("POST", `${uploadAt(idea, done)}/finish`, { body, signal })), why: now.why };
    }
    await pause(LOOK_MS);
  }
}

/** The hub takes no more of it: what it has becomes the file. */
async function kept(idea: string, upload: Begun, error: unknown): Promise<unknown> {
  await request<IdeaFile>("POST", `${uploadAt(idea, upload.id)}/finish`)
    .then((file) => uploadsOf(idea).arrived(file))
    .catch(() => {});
  return error;
}

/** Makes a file of a recording whose page was closed. */
export const keepRecording = (idea: string, upload: string) => request<IdeaFile>("POST", `${uploadAt(idea, upload)}/finish`);
