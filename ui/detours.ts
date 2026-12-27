// Detours (IDEA-037, client-api.md §5.21): an idea that went off from another one. It is a page like any
// other; what is here says what it belongs to, and brings any of it back.

import { request } from "./hub";
import type { Idea } from "./ideas";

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
export const goOff = (id: string, title: string, key: string, from?: { thought: string; words: string }) =>
  request<Idea>("POST", at(id, "/detours"), { body: { title, body: from ? quote(from.words) : "", ...(from ? { thought: from.thought } : {}) }, key });
export const settleDetour = (id: string, state: DetourState | "main") => request<Detours>("POST", at(id, "/detour"), { body: { state } });
/** Answers the page the words went to. */
export const bringBack = (id: string, words: string) => request<Idea>("POST", at(id, "/detour/back"), { body: { words } });

const quote = (words: string) => words.split(/\r?\n/).map((line) => `> ${line}`).join("\n") + "\n";

/** A title from what somebody said: its first words. */
export function titleFrom(words: string): string {
  const line = words.replace(/\s+/g, " ").trim();
  if (line.length <= 60) return line;
  const cut = line.slice(0, 60);
  return `${cut.slice(0, cut.lastIndexOf(" ") > 20 ? cut.lastIndexOf(" ") : 60)}…`;
}

/** A page in the parts a person picks from: its paragraphs, with a list or a code block as one. */
export function partsOf(body: string): string[] {
  const parts: string[] = [];
  let now: string[] = [];
  let fence = "";
  const end = () => {
    if (now.some((line) => line.trim())) parts.push(now.join("\n"));
    now = [];
  };
  for (const line of body.split(/\r?\n/)) {
    const mark = /^ {0,3}(`{3,}|~{3,})/.exec(line)?.[1];
    if (fence) {
      now.push(line);
      if (mark && mark[0] === fence[0] && mark.length >= fence.length && line.trim() === mark) fence = "";
      continue;
    }
    if (!line.trim()) end();
    else {
      now.push(line);
      if (mark) fence = mark;
    }
  }
  end();
  return parts;
}

/** The idea that a link in a page goes to, "" for any other link. */
export const ideaOfLink = (url: string): string => /^#(idea_[A-Za-z0-9_-]+)$/.exec(url)?.[1] ?? "";
