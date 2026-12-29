// Detours (IDEA-037, client-api.md §5.21): an idea that went off from another one. It is a page like any
// other; what is here says what it belongs to, and brings any of it back.

import { signal } from "nsh";
import { ApiError, request } from "./hub";
import { type Idea, ideaFailure } from "./ideas";
import type { Route } from "./store";

type By = { id: string; name: string };
export type DetourState = "open" | "back" | "dropped" | "own";
/** Either end of a detour, as the other one shows it: `id` and `title` are of the idea at that end. */
export type Detour = {
  id: string;
  title: string;
  /** The words of the thought it went off on, while that is there. */
  thought: string | null;
  state: DetourState;
  changed: { by: By; at_ms: number } | null;
  by: By;
  created_at_ms: number;
  updated_at_ms: number;
};
/** `of`: what this idea went off from. `detours`: what went off from it. */
export type Detours = { of: Detour | null; detours: Detour[] };
export const NONE: Detours = { of: null, detours: [] };

const at = (id: string, rest: string) => `/v1/ideas/${encodeURIComponent(id)}${rest}`;

export const listDetours = async (id: string): Promise<Detours> => {
  const found = await request<Partial<Detours>>("GET", at(id, "/detours"));
  return { of: found?.of ?? null, detours: found?.detours ?? [] };
};
export const goOff = (id: string, title: string, key: string, from?: { thought: string; words: string } | { said: string }) =>
  request<Idea>("POST", at(id, "/detours"), { body: { title, body: !from ? "" : "said" in from ? from.said : quote(from.words), ...(from && "thought" in from ? { thought: from.thought } : {}) }, key });
export const settleDetour = (id: string, state: DetourState | "main") => request<Detours>("POST", at(id, "/detour"), { body: { state } });
/** Answers the page the words went to, which is `of` or none. */
export const bringBack = (id: string, words: string, of: string) => request<Idea>("POST", at(id, "/detour/back"), { body: { words, of } });

/** Where back goes from the idea on the screen: a detour is on the page of its idea. */
export const backFromIdea = signal<Route>({ name: "ideas" });

/** Why something about a detour did not work, with nothing said of words that are kept. */
export function detourFailure(error: unknown): string {
  if (error instanceof ApiError && error.status === 404) return "One of the two pages changed: this is no side thought of it any more, or it was deleted.";
  if (error instanceof ApiError && error.code === "conflict") return "Somebody changed it at the same moment. Look again, then try once more.";
  return ideaFailure(error).replace(" Your words are kept on this device.", " Try again in a moment.");
}

const quote = (words: string) => words.split(/\r?\n/).map((line) => `> ${line}`).join("\n") + "\n";

/** A title from what somebody said: its first words. */
export function titleFrom(words: string): string {
  const line = words.replace(/\s+/g, " ").trim();
  if (line.length <= 60) return line;
  const cut = line.slice(0, 60);
  return `${cut.slice(0, cut.lastIndexOf(" ") > 20 ? cut.lastIndexOf(" ") : 60)}…`;
}

/** Where a code block begins, also in a list or a quote: its marks, "" for any other line. */
function fenceOf(line: string): string {
  const [, mark = "", after = ""] = /^\s*(?:(?:[-*+>]|\d+[.)])\s*)*(`{3,}|~{3,})(.*)$/.exec(line) ?? [];
  return mark.startsWith("`") && after.includes("`") ? "" : mark;
}

/** A page in the parts a person picks from: its paragraphs, with a list or a code block as one. */
export function partsOf(body: string): string[] {
  const parts: string[] = [];
  let now: string[] = [];
  let fence = "";
  let quoted = false;
  const end = () => {
    if (now.some((line) => line.trim())) {
      const words = now.join("\n");
      // What is set in under an entry of a list belongs to that entry.
      if (/^(?: {2,}|\t)/.test(words) && /^\s*(?:[-*+]|\d+[.)])\s/.test(parts.at(-1) ?? "")) parts[parts.length - 1] += `\n\n${words}`;
      else parts.push(words);
    }
    now = [];
  };
  for (const line of body.split(/\r?\n/)) {
    // A code block in a quote ends with the quote.
    if (quoted && !/^\s*>/.test(line)) fence = "";
    if (fence) {
      now.push(line);
      const mark = (quoted ? line.replace(/^\s*(?:>\s*)+/, "") : line).trim();
      if (mark.length >= fence.length && mark === fence[0].repeat(mark.length)) fence = "";
    } else if (!line.trim()) end();
    else {
      now.push(line);
      fence = fenceOf(line);
      quoted = !!fence && /^\s*>/.test(line);
    }
  }
  end();
  return parts;
}

/** The idea that a link in a page goes to, "" for any other link. */
export const ideaOfLink = (url: string): string => /^#(idea_[A-Za-z0-9_-]+)$/.exec(url)?.[1] ?? "";
