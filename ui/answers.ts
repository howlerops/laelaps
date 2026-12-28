// A question that an agent ends on, with a numbered list of answers under it (IDEA-041): the list is
// shown as buttons, so that a press answers it. Anything else it says stays as it is.

import type { Item } from "./transcript";

/** At most this many answers, of at most this many characters, or it is a list of something else. */
const MOST = 6;
const LONGEST = 160;
/** What a press on it says when the person leaves the choice to the agent. */
export const JUST_DECIDE = "Just decide";

/** The words of an answer without their Markdown. */
const plain = (text: string) =>
  text
    .replace(/\[([^\]]*)\]\([^)]*\)/g, "$1")
    .replace(/(\*\*|__|`)/g, "")
    .replace(/^[*_](.+)[*_]$/, "$1")
    .trim();

/** The question at the end of `text` and its answers, or null when it doesn't end on one: a line that
 * ends with a question mark, then a list numbered from 1, and nothing after it. */
export function answersIn(text: string): { before: string; answers: string[] } | null {
  const lines = text.trimEnd().split("\n");
  const answers: string[] = [];
  let at = lines.length - 1;
  for (; at >= 0; at -= 1) {
    const line = lines[at]!;
    if (!line.trim()) continue;
    const [, number, words] = /^ {0,3}(\d{1,2})[.)]\s+(.+)$/.exec(line) ?? [];
    if (!number) break;
    answers.unshift(plain(words!));
    if (Number(number) === 1) {
      at -= 1;
      break;
    }
  }
  const numbered = lines.slice(at + 1).filter((line) => line.trim());
  if (answers.length < 2 || answers.length > MOST || answers.some((a) => !a || a.length > LONGEST)) return null;
  if (!numbered.every((line, i) => new RegExp(`^ {0,3}${i + 1}[.)]\\s`).test(line))) return null;
  while (at >= 0 && !lines[at]!.trim()) at -= 1;
  if (at < 0 || !/\?[*_"”')\]]*\s*$/.test(lines[at]!)) return null;
  return { before: lines.slice(0, at + 1).join("\n"), answers };
}

/** The answers a conversation waits for, and its items without the list that is shown as buttons.
 * Only for what the agent said last: once somebody wrote after it, the list reads as it was. */
export function asked(items: Item[]): { items: Item[]; answers: string[] } {
  const last = items.findLastIndex((item) => item.kind === "text" || item.kind === "user" || item.kind === "interrupt");
  const item = items[last];
  const found = item?.kind === "text" && !item.open ? answersIn(item.text ?? "") : null;
  if (!found) return { items, answers: [] };
  return { items: items.map((each, i) => (i === last ? { ...each, text: found.before } : each)), answers: found.answers };
}
