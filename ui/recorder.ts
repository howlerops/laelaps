// A talk recorded on an idea's page (client-api.md §5.21, IDEA-018). Its sound goes to the hub as somebody
// talks, so a page that closes loses the last seconds and no more. The browser records (ui/web-host.js);
// where there is none (the terminal, a phone's own app) nothing of this is offered.

import { host, signal, untracked } from "nsh";
import { ApiError, request } from "./hub";
import { fileFailure, type IdeaFile, uploadsOf } from "./ideaFiles";
import { newKey, talkTitle } from "./ideas";
import { stopHearing } from "./moments";
import { landed } from "./talking";
import { type Begun, pace, patient, uploadAt } from "./uploads";

/** What the page shows of the recording. `level` is how loud it is, 0 to 1; `quiet`: the browser gets no
 * sound; `waiting`: no connection, and the sound is kept here meanwhile; `talk`: it goes to Teumi after
 * (talking.ts). */
export type Recording = { idea: string; state: "on" | "saving"; seconds: number; level: number | null; quiet: boolean; waiting: boolean; talk: boolean };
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

/** Why there is no recording, and what to press after. */
const refused = (why: string, talk: boolean) => {
  const again = `then press ${talk ? "Talk" : "Record"} again.`;
  if (why === "denied") return `Laelaps may not use the microphone. Allow it for this site, in most browsers with the icon beside the address, ${again}`;
  if (why === "none") return "No microphone was found.";
  if (why === "busy") return `Another app or page is using the microphone. Close it there, ${again}`;
  return "This browser could not start recording.";
};
const CUT: Record<string, string> = { interrupted: "The microphone was taken away, so the recording stopped. What was said until then is saved." };
const LOOK_MS = 400;
const pause = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));
const two = (n: number) => String(n).padStart(2, "0");

/** "Recording of Dec 26 at 2:05 PM.m4a". */
export function nameOfTalk(type: string, now = new Date()): string {
  const hour = now.getHours();
  const kind = type.includes("webm") ? "webm" : type.includes("ogg") ? "ogg" : "m4a";
  return `${talkTitle(now).replace("Notes", "Recording")} at ${hour % 12 || 12}:${two(now.getMinutes())} ${hour < 12 ? "AM" : "PM"}.${kind}`;
}

const show = (next: Partial<Recording>) => {
  const now = untracked(recording);
  if (now) recording.set({ ...now, ...next });
};

/** Whose page is open, with the bar that shows a recording and stops it. */
let open: string | null = null;
export const recorderShown = (idea: string) => void (open = idea);
export function recorderHidden(idea: string) {
  if (open === idea) open = null;
  if (wanted?.idea === idea) leaveAsking();
  if (untracked(recording)?.idea === idea) stopRecording();
}

/** A recording that ended and could not be saved. All of it is still on this page. */
export type Unsaved = { idea: string; id: string; name: string; type: string; key: string; talk: boolean };
/** With what to say about it. */
export const unsaved = signal<(Unsaved & { text: string }) | null>(null);
let asking = false;
/** What the microphone is wanted for since that press, or null when somebody let it be meanwhile. */
let wanted: { idea: string; talk: boolean } | null = null;
/** The browser asks the person whether this page may listen: for what, once that takes a moment. */
export const permission = signal<{ idea: string; talk: boolean } | null>(null);
const ASKS_MS = 400;

/** Leaves it: the browser's question may still stand there, and a yes to it starts nothing. */
export function leaveAsking() {
  wanted = null;
  permission.set(null);
}

/** A recording can start here now: something records, none is going on, and none waits to be saved. */
export const canRecord = (id: string) => !!records() && !recording() && unsaved()?.idea !== id;

/** Asks for the microphone and records until [`stopRecording`]. With `talk`, what was said goes to Teumi. */
export async function startRecording(idea: string, talk = false): Promise<void> {
  if (untracked(recording)) return;
  if (untracked(unsaved)) return recorderNote.set({ idea, text: "Your last recording, on another idea, isn't saved yet. Go back there and save it first." });
  wanted = { idea, talk };
  stopHearing();
  recorderNote.set({ idea, text: "" });
  // The browser still asks, from a press before this one: its answer counts for this one.
  if (asking) return permission.set(wanted);
  asking = true;
  const asks = setTimeout(() => permission.set(wanted), ASKS_MS);
  const got = (await host.call("record.start", {}, { timeout: 0 }).catch(() => ({ error: "failed" }))) as { id: string; type: string; error?: undefined } | { error: string };
  clearTimeout(asks);
  asking = false;
  const now = wanted;
  leaveAsking();
  if (got.error !== undefined) return now ? recorderNote.set({ idea: now.idea, text: refused(got.error, now.talk) }) : undefined;
  // The person let it be, or went elsewhere, while the browser asked: nothing there would show that it listens.
  if (!now || open !== now.idea) return void (await close(got.id));
  ({ idea, talk } = now);
  recording.set({ idea, state: "on", seconds: 0, level: 0, quiet: false, waiting: false, talk });
  stop = async () => {
    show({ state: "saving" });
    await host.call("record.stop", { id: got.id }, { timeout: 0 });
  };
  await bring({ idea, id: got.id, name: nameOfTalk(got.type), type: got.type.split(";")[0], key: newKey(), talk });
}

/** Saves a recording, while it goes on and after. */
async function bring(what: Unsaved): Promise<void> {
  const { idea, id } = what;
  const watch = setInterval(async () => {
    const now = await look(id, Number.MAX_SAFE_INTEGER).catch(() => null);
    if (now) show({ seconds: now.seconds, level: now.level, quiet: now.quiet, ...(now.ended && { state: "saving" as const }) });
  }, LOOK_MS);
  let text = "";
  try {
    const { file, why } = await save(what);
    text = CUT[why ?? ""] ?? "";
    if (file) {
      const now = await uploadsOf(idea).arrived(file);
      if (what.talk) landed(idea, now);
    } else text = "Nothing was recorded.";
    await close(id);
  } catch (error) {
    await host.call("record.stop", { id }, { timeout: 0 }).catch(() => {});
    unsaved.set({ ...what, text: `The recording could not be saved. ${fileFailure(error)} All of it is still on this page: try again, or download it.` });
  }
  clearInterval(watch);
  recording.set(null);
  recorderNote.set({ idea, text });
}

const close = (id: string) => host.call("record.close", { id }, { timeout: 0 }).catch(() => {});

export async function saveAgain(): Promise<void> {
  const what = untracked(unsaved);
  if (!what) return;
  unsaved.set(null);
  recorderNote.set({ idea: what.idea, text: "" });
  recording.set({ idea: what.idea, state: "saving", seconds: 0, level: null, quiet: false, waiting: false, talk: what.talk });
  await bring(what);
}

export const downloadUnsaved = () => host.call("record.keep", { id: untracked(unsaved)?.id, name: untracked(unsaved)?.name }, { timeout: 0 });

/** Lets go of it. What the hub has of it is a file on the idea. */
export async function dropUnsaved(): Promise<void> {
  const what = untracked(unsaved);
  if (!what) return;
  unsaved.set(null);
  recorderNote.set({ idea: what.idea, text: "" });
  await close(what.id);
}

let stop: () => Promise<void> = async () => {};
/** Ends the recording. It is a file on its idea once its last seconds are saved. */
export const stopRecording = () => void (untracked(recording)?.state === "on" && stop().catch(() => {}));

const look = (id: string, from: number, to = from) => host.call("record.look", { id, from, to }) as Promise<Look>;

/** Sends what there is, and then what comes, until the recording ended and all of it is there. */
async function save({ idea, id, name, type, key }: Unsaved): Promise<{ file: IdeaFile | null; why: string | null }> {
  // As long as the page is open somebody may be talking: it tries for ever.
  const ask = <T>(call: (signal: AbortSignal) => Promise<T>, slow?: () => void) => patient(call, (waiting) => show({ waiting }), () => false, { ever: true, slow });
  const begin = async (): Promise<Begun> => {
    const begun = await ask((signal) => request<Begun>("POST", uploadAt(idea), { body: { name, mime_type: type }, key, signal })).catch((error) => {
      if (error instanceof ApiError && error.code === "file_not_added") return null;
      throw error;
    });
    if (begun && !begun.file) return begun;
    // It lay so long without a connection that the hub ended it: this is another one, with all of it.
    key = newKey();
    return begin();
  };
  let upload = await begin();
  const speed = pace(upload.part_size);
  let lost = 0;
  for (;;) {
    const { id: there, at } = upload;
    const now = await look(id, at, speed.end(at, Number.MAX_SAFE_INTEGER));
    if (now.url) {
      const data = await (await fetch(now.url)).blob();
      const began = Date.now();
      try {
        upload = await ask((signal) => request<Begun>("PUT", `${uploadAt(idea, there)}?at=${at}`, { file: { type: "application/octet-stream", data: data.slice(0, speed.end(at, at + data.size) - at) }, signal }), speed.slower);
        speed.took(Date.now() - began);
        if (upload.at > at) lost = 0;
      } catch (error) {
        // All of it is still here, so it can begin again; where the idea is gone, that says so.
        if (!(error instanceof ApiError) || error.status !== 404 || ++lost > 2) throw error;
        upload = await begin();
      }
      continue;
    }
    if (now.ended) {
      if (now.size === 0) {
        await request("DELETE", uploadAt(idea, there)).catch(() => {});
        return { file: null, why: now.why };
      }
      // How long it is and where to jump in it: the browser knows only now, and it belongs at the front.
      const body = now.head ? { head: now.head } : undefined;
      try {
        return { file: await ask((signal) => request<IdeaFile>("POST", `${uploadAt(idea, there)}/finish`, { body, signal })), why: now.why };
      } catch (error) {
        if (!(error instanceof ApiError) || error.status !== 404 || ++lost > 2) throw error;
        upload = await begin();
        continue;
      }
    }
    await pause(LOOK_MS);
  }
}

/** Makes a file of a recording whose page was closed. */
export const keepRecording = (idea: string, upload: string) => request<IdeaFile>("POST", `${uploadAt(idea, upload)}/finish`);
