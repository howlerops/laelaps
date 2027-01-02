// Comments on an idea's page, and changes that somebody suggests there (IDEA-046, client-api.md §5.21).

import { ApiError, request, session } from "./hub";
import { type Idea, ideaFailure, type Person } from "./ideas";
import { place, type Spot } from "./places";

type Did = { by: Person; at_ms: number };
/** `quote`: the words of the page it is about, "" for all of it. `change`: what they would become, for a
 * suggested change. `on`: the comment it answers. `asked`: who sent it to their agent last. */
export type Comment = Spot & {
  id: string;
  on: string | null;
  words: string;
  change: string | null;
  state: "open" | "done" | "accepted" | "declined";
  settled: Did | null;
  asked: Did | null;
  by: Person;
  created_at_ms: number;
};
/** A comment with what was said and suggested under it. */
export type Thread = { first: Comment; answers: Comment[] };

/** Most comments that go to Teumi at once (the hub takes no more), and most letters in one. */
export const SEND_MAX = 50;
export const WORDS_MAX = 4000;

const at = (id: string, comment = "", rest = "") => `/v1/ideas/${encodeURIComponent(id)}/comments${comment && `/${encodeURIComponent(comment)}`}${rest}`;
export const listComments = async (id: string): Promise<Comment[]> => (await request<{ comments?: Comment[] }>("GET", at(id)))?.comments ?? [];
/** `key` names one press, so that trying it again after a lost answer adds nothing twice. */
export const addComment = (id: string, said: Partial<Spot> & { words?: string; change?: string; on?: string }, key: string) => request<Comment>("POST", at(id), { body: said, key });
export const settleComment = (id: string, comment: string, state: "open" | "done" | "declined") => request<Comment>("POST", at(id, comment, "/state"), { body: { state } });
export const acceptChange = (id: string, comment: string) => request<{ comment: Comment; idea: Idea }>("POST", at(id, comment, "/accept"), { body: {} });
export const deleteComment = (id: string, comment: string) => request("DELETE", at(id, comment));

/** Why something about a comment did not work. */
export function commentFailure(error: unknown): string {
  if (error instanceof ApiError) {
    if (error.code === "words_changed") return "Somebody changed these words on the page since. Have Teumi fit it in, or decline it.";
    if (error.code === "words_twice") return "The page says these words in more than one place. Pick a few more around them.";
    if (error.code === "not_open") return "Somebody declined this meanwhile.";
    if (error.code === "accepted") return "This is on the page already. Undo it there.";
    if (error.code === "conflict") return "Somebody is saving the page right now. Try again in a moment.";
    if (error.code === "comment_not_added") return "That wasn't added: the comment was deleted, or the page has 500 open ones.";
    if (error.status === 404) return "This comment is gone. Somebody deleted it.";
    if (error.status === 403) return "You can read this, but not comment on it.";
    if (error.status === 413) return "That's too long for a comment, or for the page.";
  }
  return ideaFailure(error).replace("Your words are kept on this device.", "Try again in a moment.");
}

/** Each comment with its answers, the oldest first. */
export function threadsOf(all: Comment[]): Thread[] {
  const threads = all.filter((c) => !c.on).map((first): Thread => ({ first, answers: [] }));
  const by = new Map(threads.map((t) => [t.first.id, t]));
  for (const c of all) if (c.on) by.get(c.on)?.answers.push(c);
  return threads;
}
export const suggests = (c: Comment) => c.change !== null;
/** Somebody still has to say something to it. */
export const isOpen = ({ first, answers }: Thread) => first.state === "open" || answers.some((c) => suggests(c) && c.state === "open");
/** It can go to Teumi: a question or a wish, and no change that waits for a yes. */
export const canGo = ({ first }: Thread) => !suggests(first) && first.state === "open";
/** Teumi hasn't heard of it, or not of what a person said since. */
export const isNew = ({ first, answers }: Thread) => [first, ...answers].some((c) => !c.by.agent && c.created_at_ms > (first.asked?.at_ms ?? 0));
export const isMine = (c: Comment) => c.by.id === session()?.user?.id;

/** Whether the page still says what it is about. */
export const stands = (text: string, c: Comment) => !c.quote || typeof place(text, c) !== "string";

/** Words of a page as a person reads them, on one line. */
export const readable = (words: string) =>
  words
    .replace(/^[ \t>]*(?:#{1,6}|[-*+]|\d{1,9}[.)])[ \t]+/gm, "")
    .replace(/!?\[([^\]\n]*)\]\((?:[^()\n]|\([^()\n]*\))*\)/g, "$1")
    .replace(/\*\*|~~|`/g, "")
    .replace(/\s+/g, " ")
    .trim();
export const short = (words: string, most = 140) => (words.length > most ? `${words.slice(0, most).trimEnd()}…` : words);
