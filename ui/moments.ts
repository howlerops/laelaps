// Hearing what somebody said (client-api.md §5.21, IDEA-020): one player for the whole app, so that
// nothing ever talks over anything else, and the sentences of a talk with where each one was said.

import { AudioPlayer, platform, signal, untracked } from "nsh";
import { listFiles, uploadsOf } from "./ideaFiles";
import type { Talk, Thought } from "./ideas";
import { recording } from "./recorder";

/** A little before the words, so that the first one is whole. */
const LEAD_S = 0.3;
/** A jump that ends further from where it should is made once more. */
const NEAR_S = 1;

/** A stretch of a talk that can be heard: `key` is whose button it is. */
export type Moment = { key: string; idea: string; talk: string; said: readonly [number, number] | null; toEnd?: boolean };
type Hearing = { key: string; idea: string; talk: string; state: "loading" | "playing" | "paused"; at: number; length: number; over: boolean; note: string };

export const hearing = signal<Hearing | null>(null);
let player: { file: string; url: string; sound: AudioPlayer; known: boolean } | null = null;
/** Where the words end, in seconds, for a stretch that stops there. */
let until: number | null = null;
/** Where the sound was sent, until it is known to have got there. */
let sent: number | null = null;

const change = (to: Partial<Hearing>) => {
  const now = untracked(hearing);
  if (now) hearing.set({ ...now, ...to });
};

export function stopHearing() {
  player?.sound.dispose();
  player = null;
  hearing.set(null);
}

/** The recording a talk came of, while it is there. */
export const recordingOf = (idea: string, talk: string) => (uploadsOf(idea).files() ?? []).find((f) => f.reading?.talk_id === talk && !!f.url) ?? null;

/** Not while this page records: the microphone would hear it too. */
export const canHear = (idea: string, talk: string, said: readonly [number, number] | null) => !!said && platform.idiom !== "terminal" && !recording() && !!recordingOf(idea, talk);

/** Reads the files of an idea anew, for a page without the list of them: a recording may have become this
 * talk just now, and the link to it runs out within a day. */
export const findRecordings = async (idea: string) => uploadsOf(idea).files.set((await listFiles(idea)).files);

function open(file: string, url: string) {
  if (player?.file === file && player.url === url) return player.sound;
  player?.sound.dispose();
  const sound = new AudioPlayer(url);
  const mine = (what: () => void) => player?.sound === sound && what();
  sound.on("load", ({ duration }) =>
    mine(() => {
      player!.known = true;
      change({ length: Number.isFinite(duration) ? duration : 0 });
    }),
  );
  sound.on("progress", ({ currentTime }) =>
    mine(() => {
      // Some players forget a jump that came before they knew the recording.
      if (sent !== null && player!.known && sound.state === "playing") {
        const off = Math.abs(currentTime - sent) > NEAR_S;
        const to = sent;
        sent = null;
        if (off) return sound.seek(to);
      }
      change({ at: currentTime });
      if (until !== null && currentTime >= until) pauseHearing();
    }),
  );
  sound.on("end", () => mine(() => change({ state: "paused", over: true })));
  sound.on("error", () => mine(failed));
  player = { file, url, sound, known: false };
  return sound;
}

const failed = () => {
  player?.sound.dispose();
  player = null;
  change({ state: "paused", note: "This recording didn't play. Press again, or open it under Files on the idea's page." });
  const now = untracked(hearing);
  // Its link may have run out.
  if (now) void findRecordings(now.idea).catch(() => {});
};

export function pauseHearing() {
  player?.sound.pause();
  change({ state: "paused" });
}

/** Plays a moment. Everything up to `play()` happens in the press itself: a phone starts no sound later. */
export async function hear({ key, idea, talk, said, toEnd }: Moment) {
  const file = untracked(() => recordingOf(idea, talk));
  if (!said || !file) return;
  const from = Math.max(0, said[0] / 1000 - LEAD_S);
  until = toEnd ? null : said[1] / 1000 + LEAD_S;
  hearing.set({ key, idea, talk, state: "loading", at: from, length: untracked(hearing)?.length ?? 0, over: false, note: "" });
  try {
    const sound = open(file.id, file.url);
    sent = from;
    sound.seek(from);
    await sound.play();
    if (player?.sound === sound && untracked(hearing)?.state === "loading") change({ state: "playing" });
  } catch {
    if (untracked(hearing)?.key === key) failed();
  }
}

/** Goes on from where it was paused, to the end of the talk. */
export async function hearOn() {
  if (!player) return;
  const { sound } = player;
  until = null;
  change({ state: "playing" });
  await sound.play().catch(() => player?.sound === sound && failed());
}

// ---- the sentences of a talk ----------------------------------------------------------------------

/** `n` is its number, from 1. `gap` is what stands between it and the one before: white space. */
export type Sentence = { n: number; words: string; gap: string; start: number; end: number; said: readonly [number, number] | null };

/** The hub counts in bytes of UTF-8, and a string here does not. */
export function sentencesOf(talk: Talk): Sentence[] {
  const text = talk.body ?? "";
  const out: Sentence[] = [];
  let [bytes, at, before] = [0, 0, 0];
  const go = (to: number) => {
    while (bytes < to && at < text.length) {
      const code = text.codePointAt(at)!;
      bytes += code < 0x80 ? 1 : code < 0x800 ? 2 : code < 0x10000 ? 3 : 4;
      at += code < 0x10000 ? 1 : 2;
    }
    return at;
  };
  for (const [start, end, from, to] of talk.sentences ?? []) {
    const first = go(start);
    const last = go(end);
    out.push({ n: out.length + 1, words: text.slice(first, last), gap: text.slice(before, first), start, end, said: from === null || to === null ? null : [from, to] });
    before = last;
  }
  return out;
}

/** The thought that has a part of these sentences, if one does. */
export const thoughtIn = (thoughts: readonly Thought[], from: Sentence, to: Sentence) => thoughts.find((t) => t.start < to.end && t.end > from.start) ?? null;
