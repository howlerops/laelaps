// Words of a page that somebody points at (IDEA-046): the likeliest place for them in a text that goes on
// changing, to mark it, and the way between what a page shows and the Markdown it is written in.
// Nothing is changed by this: the hub, which has every version, follows the words that a change is for
// (crates/shared-text/src/place.rs).

import { TextView, type TextViewDocument } from "nsh/base";

/** Most characters kept of what stands before the words, and of what stands after them. */
export const AROUND = 120;
/** From and to in the text, or why there is no one place. */
export type Place = readonly [number, number] | "many" | "gone";
/** Words of a page as it is written, and what stands around them. */
export type Spot = { quote: string; before: string; after: string };
/** The whole page. */
export const WHOLE: Spot = { quote: "", before: "", after: "" };

/** So many characters that still stand right before or right after the words say that it is them. Words this
 * long or longer, twice over, say it by themselves. */
const NEAR = 24;
const LONG = 40;
/** Fewer than this beside the words, where the text began or ended there, say nothing once it goes on. */
const SOME = 4;

const halfOf = (text: string, n: number, pair: number) => (text.charCodeAt(n) & 0xfc00) === pair;
/** How many units `text` has alike with `before` when both are read back from `at`, in whole characters. */
function alikeBefore(text: string, at: number, before: string): number {
  let n = 0;
  while (n < before.length && n < at && text[at - 1 - n] === before[before.length - 1 - n]) n++;
  return n > 0 && halfOf(text, at - n, 0xdc00) ? n - 1 : n;
}
/** The same with `after`, read on from `at`. */
function alikeAfter(text: string, at: number, after: string): number {
  let n = 0;
  while (n < after.length && at + n < text.length && text[at + n] === after[n]) n++;
  return n > 0 && halfOf(text, at + n - 1, 0xd800) ? n - 1 : n;
}

/** Finds `quote` in `text`: where it is more than once, the one with most of the same around it. Words that
 * stand there with nothing of what was around them are others that read the same. */
export function place(text: string, { quote, before, after }: Spot): Place {
  if (!quote) return "gone";
  // Mostly nothing around them changed: that is one search, and no look at every place that reads the same.
  const whole = text.indexOf(before + quote + after);
  if (whole >= 0 && before.length + after.length >= NEAR) {
    const from = whole + before.length;
    return text.indexOf(before + quote + after, whole + 1) < 0 ? [from, from + quote.length] : "many";
  }
  let best: [number, number] | null = null;
  let same = false;
  for (let at = text.indexOf(quote); at >= 0; at = text.indexOf(quote, at + 1)) {
    const like = alikeBefore(text, at, before) + alikeAfter(text, at + quote.length, after);
    if (best && like === best[1]) same = true;
    else if (!best || like > best[1]) [best, same] = [[at, like], false];
  }
  if (!best || same) return best ? "many" : "gone";
  const [from, to] = [best[0], best[0] + quote.length];
  const [left, right] = [[...before], [...after]];
  const still =
    [...quote].length >= LONG ||
    (from === before.length && text.startsWith(before)) ||
    (left.length >= SOME && text.slice(0, from).endsWith(left.slice(-NEAR).join(""))) ||
    (text.length - to === after.length && text.endsWith(after)) ||
    (right.length >= SOME && text.startsWith(right.slice(0, NEAR).join(""), to));
  return still ? [from, to] : "gone";
}

/** The words from `from` to `to`, with what stands around them. */
export const spotAt = (text: string, from: number, to: number): Spot => ({
  quote: text.slice(from, to),
  before: [...text.slice(Math.max(0, from - 2 * AROUND - 2), from)].slice(-AROUND).join(""),
  after: [...text.slice(to, to + 2 * AROUND + 2)].slice(0, AROUND).join(""),
});

// ---- between what is shown and how it is written ------------------------------------------------
// Both have the same letters and digits in the same order. What is between them differs: marks, links,
// line ends. So a place goes over as "from the 12th letter to the 30th".

const LETTER = /[\p{L}\p{N}]/u;
/** The letters of a text, and where each one is in it. */
function letters(text: string): { all: string; at: number[] } {
  let all = "";
  const at: number[] = [];
  for (let n = 0; n < text.length; ) {
    const one = String.fromCodePoint(text.codePointAt(n)!);
    if (LETTER.test(one)) for (let unit = 0; unit < one.length; unit++) at.push(n + unit);
    if (LETTER.test(one)) all += one;
    n += one.length;
  }
  return { all, at };
}

const blank = (words: string) => " ".repeat(words.length);
/** Numbers of a list, which a page counts by itself. */
const NUMBERS = /^[ \t>]*\d{1,9}[.)](?=[ \t])/gm;
/** What is written and not shown: where a link goes, the words for a picture, a tag. */
const unshown = (markdown: string) =>
  markdown
    .replace(/^ {0,3}\[[^\]\n]+\]:.*$/gm, blank)
    .replace(NUMBERS, blank)
    .replace(/^([ \t>]*[-*+][ \t]+)\[[xX]\]/gm, blank)
    .replace(/^[ \t]*>[ \t]*\[!\w+\][ \t]*$/gm, blank)
    .replace(/!\[[^\]\n]*\](?:\((?:[^()\n]|\([^()\n]*\))*\))?/g, blank)
    .replace(/\[\^[^\]\n]+\]/g, blank)
    .replace(/\]\((?:[^()\n]|\([^()\n]*\))*\)/g, blank)
    .replace(/<\/?[a-zA-Z][\w-]*(?:\s[^<>\n]*)?\/?>/g, blank)
    .replace(/&(?:#\d+|#[xX][\da-fA-F]+|\w+);/g, blank);
/** The letters of a page that it shows, where they are written. Code is shown as it is, but for its first line. */
const written = (markdown: string) =>
  letters(
    markdown
      .split(/(^[ \t>]*(?:```|~~~)[^]*?(?:^[ \t>]*(?:```|~~~)[ \t]*$|$(?![^])))/gm)
      .map((part, n) => (n % 2 ? part.replace(/^.*/, blank) : unshown(part)))
      .join(""),
  );

export const shownAs = (markdown: string): TextViewDocument => TextView.parse(markdown, { preserveLineBreaks: true });

// A document's nodes, as far as this walk looks at them.
type Node = { type?: string; text?: string; code?: string; tex?: string; content?: Node[]; children?: Node[]; items?: Node[]; head?: Node[]; rows?: Node[][]; summary?: Node[]; url?: string; ordered?: boolean; start?: number };
type Walk = {
  /** What stands in place of a text, which starts at letter `from`. */
  text?: (words: string, from: number, linked: boolean) => Node[];
  /** What stands in place of what a paragraph or a heading holds, from one letter to another. */
  part?: (content: Node[], from: number, to: number) => Node[];
  unlinked?: boolean;
};

/** Goes through a page in the order it is read, and builds it anew. Answers its letters, too. */
function walk(page: TextViewDocument, how: Walk = {}): { page: TextViewDocument; all: string } {
  let all = "";
  const count = (words = "") => void (all += letters(words).all);
  const inline = (nodes: Node[], linked: boolean): Node[] =>
    nodes.flatMap((node): Node[] => {
      const from = all.length;
      if (node.type === "text") {
        count(node.text);
        return how.text?.(node.text ?? "", from, linked) ?? [node];
      }
      if (node.content) {
        const content = inline(node.content, linked || node.type === "link");
        return node.type === "link" && how.unlinked ? content : [{ ...node, content }];
      }
      count(node.code ?? node.text ?? node.tex);
      return [node];
    });
  const block = (node: Node): Node => {
    const out = { ...node };
    const from = all.length;
    if (node.type === "codeBlock") count(node.code);
    else if (node.type === "math") count(node.tex);
    else if (node.content) {
      out.content = inline(node.content, false);
      if (how.part && (node.type === "paragraph" || node.type === "heading") && all.length > from) out.content = how.part(out.content, from, all.length);
    }
    if (node.summary) out.summary = inline(node.summary, false);
    if (node.head) out.head = node.head.map(block);
    if (node.rows) out.rows = node.rows.map((row) => row.map(block));
    if (node.items) out.items = node.items.map(block);
    if (node.children) out.children = node.children.map(block);
    return out;
  };
  const blocks = (page.blocks as Node[]).map(block);
  return { page: { ...page, blocks } as TextViewDocument, all };
}

/** A part of a text, of which `is` holds or not, cut where that changes. What stands between two letters
 * goes with them when both are the same. */
function cut<T>(words: string, from: number, of: (letter: number) => T): { words: string; is: T | undefined }[] {
  const { at } = letters(words);
  const out: { words: string; is: T | undefined }[] = [];
  let end = 0;
  const put = (to: number, is: T | undefined) => {
    if (to <= end) return;
    const last = out[out.length - 1];
    if (last && last.is === is) last.words += words.slice(end, to);
    else out.push({ words: words.slice(end, to), is });
    end = to;
  };
  let before: T | undefined;
  at.forEach((here, n) => {
    const is = of(from + n);
    put(here, n > 0 && before === is ? is : undefined);
    put(here + 1, is);
    before = is;
  });
  put(words.length, undefined);
  return out;
}

/** The first letter at `place` or after it. */
function letterAt(at: number[], place: number): number {
  let [from, to] = [0, at.length];
  while (from < to) {
    const mid = (from + to) >> 1;
    if (at[mid] < place) from = mid + 1;
    else to = mid;
  }
  return from;
}

/** `title`: what shows over the words while a mouse rests on them. */
export type Mark = { id: string; at: readonly [number, number]; title?: string };
const text = (words: string): Node => ({ type: "text", text: words });

/** The page with marks on the words that comments are on, each a press away from its comment. Where the
 * page shows something that this can't follow, it stays without marks. */
export function marked(markdown: string, marks: Mark[]): TextViewDocument {
  const page = shownAs(markdown);
  if (marks.length === 0) return page;
  const source = written(markdown);
  const ids: (string | undefined)[] = [];
  for (const { id, at } of marks) for (let n = letterAt(source.at, at[0]); n < source.at.length && source.at[n] < at[1]; n++) ids[n] = id;
  const done = walk(page, {
    text: (words, from, linked) =>
      cut(words, from, (n) => ids[n]).map(({ words, is }) => {
        if (!is) return text(words);
        const mark: Node = { type: "highlight", content: [text(words)] };
        return linked ? mark : { type: "link", url: `#comment-${is}`, title: marks.find((m) => m.id === is)?.title ?? null, content: [mark] };
      }),
  });
  return done.all === source.all ? done.page : page;
}

/** The page with every paragraph, heading and list item a press away from being picked; `picked` is. */
export function inParts(markdown: string, picked: Spot | null): TextViewDocument {
  const source = written(markdown);
  const at = picked ? place(markdown, picked) : "gone";
  const is = (n: number) => typeof at !== "string" && source.at[n] >= at[0] && source.at[n] < at[1];
  return walk(shownAs(markdown), {
    unlinked: true,
    text: (words, from) => cut(words, from, is).map((one) => (one.is ? { type: "highlight", content: [text(one.words)] } : text(one.words))),
    part: (content, from, to) => [{ type: "link", url: `#part-${from}-${to}`, title: "Press to pick this", content }],
  }).page;
}

/** The paragraph behind a link of `inParts`, as it is written: its words without the mark of a heading or
 * a list before them. */
export function partOf(markdown: string, url: string): Spot | null {
  const [, from, to] = /^#part-(\d+)-(\d+)$/.exec(url)?.map(Number) ?? [];
  const { all, at } = written(markdown);
  if (!(to > from) || to > all.length || walk(shownAs(markdown)).all !== all) return null;
  return lines(markdown, at[from], at[to - 1] + 1);
}

/** The lines around a stretch, without what begins a heading, a quote or a list. */
function lines(markdown: string, from: number, to: number): Spot {
  const start = markdown.lastIndexOf("\n", from - 1) + 1;
  const begins = /^[ \t>]*(?:(?:[-*+]|\d{1,9}[.)])[ \t]+)?(?:\[[ xX]\][ \t]+)?(?:#{1,6}[ \t]+)?/.exec(markdown.slice(start))![0].length;
  const stop = markdown.indexOf("\n", to);
  const line = markdown.slice(0, stop < 0 ? markdown.length : stop).trimEnd().length;
  return spotAt(markdown, Math.min(start + begins, from), Math.max(line, to));
}

const MARKS = ["**", "~~", "`", "*"];
/** Marks that open in `words` and don't close there, or the other way round. */
const unpaired = (words: string) => MARKS.filter((mark) => (mark === "*" ? words.replaceAll("**", "") : words).split(mark).length % 2 === 0);

/** All that a page shows as a selection counts it: what somebody would copy of it, with the dots and the
 * numbers of its lists. */
export function copied(page: TextViewDocument, /** Blanks for the numbers of its lists, which are no letters of the page. */ bare = false): string {
  const words = (nodes: Node[] = []): string => nodes.map((node) => (node.type === "break" ? "\n" : node.content ? words(node.content) : (node.text ?? node.code ?? node.tex ?? ""))).join("");
  const block = (node: Node): string => {
    if (node.items) return node.items.map((item, n) => `${!node.ordered ? "• " : bare ? blank(`${(node.start ?? 1) + n}. `) : `${(node.start ?? 1) + n}. `}${(item.children ?? []).map(block).join("\n")}`).join("\n");
    if (node.head) return [node.head, ...(node.rows ?? [])].map((row) => row.map((cell) => words(cell.content)).join("\t")).join("\n");
    return [node.summary && words(node.summary), node.content ? words(node.content) : node.code, ...(node.children ?? []).map(block)].filter((part) => part).join("\n\n");
  };
  return (page.blocks as Node[]).map(block).filter((part) => part).join("\n\n");
}

/** What a person selected on the page, as it is written there: `start` is where it is in all that the page
 * shows. Null for a selection without a letter in it. */
export function spotOf(markdown: string, selected: string, start: number | null | undefined): Spot | null {
  const source = written(markdown);
  const page = shownAs(markdown);
  const [shown, bare] = [copied(page), copied(page, true)];
  // Platforms count what is between two paragraphs in their own ways.
  let at: number | null = null;
  if (typeof start === "number") for (let n = shown.indexOf(selected); n >= 0; n = shown.indexOf(selected, n + 1)) if (at === null || Math.abs(n - start) < Math.abs(at - start)) at = n;
  const wanted = letters(at === null ? selected.replace(NUMBERS, blank) : bare.slice(at, at + selected.length)).all;
  if (!wanted) return null;
  // Where the letters of the two don't go along, or nobody says where it starts, only words that are there
  // once are found: the nearest ones could be others.
  const sure = at !== null && letters(bare).all === source.all;
  if (!sure && source.all.indexOf(wanted) !== source.all.lastIndexOf(wanted)) return null;
  const before = letters(bare.slice(0, at ?? 0)).all.length;
  let found = -1;
  for (let n = source.all.indexOf(wanted); n >= 0; n = source.all.indexOf(wanted, n + 1)) {
    if (found < 0 || Math.abs(n - before) < Math.abs(found - before)) found = n;
  }
  if (found < 0) return null;
  let from = source.at[found];
  let to = source.at[found + wanted.length - 1] + 1;
  // A full stop that was selected, past the marks that end before it.
  for (const one of /[^\p{L}\p{N}]*$/u.exec(selected)![0].trimEnd()) {
    const marks = /^[*~`]*/.exec(markdown.slice(to))![0].length;
    if (markdown[to] === one) to += 1;
    else if (marks > 0 && markdown[to + marks] === one) to += marks + 1;
    else break;
  }
  for (const mark of unpaired(markdown.slice(from, to))) {
    if (markdown.startsWith(mark, to)) to += mark.length;
    else if (markdown.slice(0, from).endsWith(mark)) from -= mark.length;
  }
  return spotAt(markdown, from, to);
}

/** The words to start from when they are to be changed: whole lines where a mark would be cut in two. */
export function toChange(markdown: string, spot: Spot): Spot {
  const at = place(markdown, spot);
  if (typeof at === "string") return spot;
  const halfLink = /\[[^\]\n]*$|^[^[\n]*\]\(/.test(spot.quote);
  return unpaired(spot.quote).length > 0 || halfLink ? lines(markdown, at[0], at[1]) : spot;
}
