// A question that an agent ends on, with a numbered list of answers under it (IDEA-041): the list is
// shown as buttons, so that a press answers it. Anything else it says stays as it is.

import type { Item } from "./transcript";

/** At most this many answers, of at most this many characters, or it is a list of something else. */
const MOST = 6;
const LONGEST = 160;
/** What a press on it says when the person leaves the choice to the agent. */
export const JUST_DECIDE = "Just decide";

/** The words of an answer without their Markdown; a name like `__init__.py` stays as it is. */
const plain = (text: string) =>
  text
    .replace(/\[([^\]]*)\]\([^)]*\)/g, "$1")
    .replace(/\*\*([^*]+)\*\*/g, "$1")
    .replace(/(^|\s)__([^_]+)__(?=[\s,;:!]|\.?$)/g, "$1$2")
    .replace(/(^|\s)([*_])([^*_\s](?:[^*_]*[^*_\s])?)\2(?=[\s,;:!]|\.?$)/g, "$1$3")
    .replace(/`([^`]+)`/g, "$1")
    .trim();

/** The question at the end of `text` and its answers, or null when it doesn't end on one: a line that
 * ends with a question mark, then a list numbered from 1, and nothing after it. A list of questions, or
 * one inside another, is no list of answers. `before` is what is left to read beside the buttons: all of
 * it when an answer has a link. */
export function answersIn(text: string): { before: string; answers: string[] } | null {
  const lines = text.trimEnd().split("\n");
  const found: { number: number; indent: number; words: string }[] = [];
  let at = lines.length - 1;
  for (; at >= 0 && found[0]?.number !== 1; at -= 1) {
    if (!lines[at]!.trim()) continue;
    const [, indent, number, words] = /^( {0,3})(\d{1,2})[.)]\s+(.+)$/.exec(lines[at]!) ?? [];
    if (!number) return null;
    found.unshift({ number: Number(number), indent: indent!.length, words: words! });
  }
  while (at >= 0 && !lines[at]!.trim()) at -= 1;
  const answers = found.map((item) => plain(item.words));
  if (answers.length < 2 || answers.length > MOST || answers.some((a) => !a || a.length > LONGEST || a.endsWith("?"))) return null;
  if (found.some((item, i) => item.number !== i + 1 || item.indent !== found[0]!.indent)) return null;
  const question = lines[at] ?? "";
  if (/^\s*(\d{1,2}[.)]|[-*+])\s/.test(question) || !/\?[*_"”')\]]*\s*$/.test(question)) return null;
  return { before: found.some((item) => item.words.includes("](")) ? text : lines.slice(0, at + 1).join("\n"), answers };
}

/** Words of a question that leaves something to pick. An agent in a task was not told how to ask, so a
 * numbered list after any other question may be its steps, or what it did. */
const PICKS = /\b(which|should|shall|prefer|would you|do you want|or)\b/i;

/** The answers a conversation waits for, and its items without the list that is shown as buttons.
 * Only for what the agent said last, in a run that did not fail: once somebody wrote after it, the list
 * reads as it was. In a task (`any` agent) the list stays in the text, and only a choice has buttons. */
export function asked(items: Item[], any = false): { items: Item[]; answers: string[]; key: string } {
  const none = { items, answers: [], key: "" };
  const last = items.findLastIndex((item) => item.kind === "text" || item.kind === "user" || item.kind === "interrupt");
  const item = items[last];
  if (item?.kind !== "text" || item.open || ["error", "stopped"].includes(items.findLast((each) => each.kind === "run")?.status ?? "")) return none;
  const found = answersIn(item.text ?? "");
  if (!found) return none;
  if (any) return PICKS.test(found.before.trimEnd().split("\n").at(-1)!) ? { items, answers: found.answers, key: item.id } : none;
  return { items: items.map((each, i) => (i === last ? { ...each, text: found.before } : each)), answers: found.answers, key: item.id };
}
