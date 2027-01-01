// What changed between two wordings of a page, for a person to read (standard §7, Earlier wordings):
// the paragraphs that changed, and in them the words, rather than lines marked + and -. transcript.ts has
// the diff of code.

import { type Change, compose, typed } from "./together";

/** Words that stayed, went or came. */
export type Part = { op: "same" | "gone" | "new"; text: string };
/** A stretch of the page: `same` counts the paragraphs that were left out, else its words. */
export type Stretch = { same: number } | { parts: Part[] };

/** Past this many differences two texts have little in common, and a walk through them would be slow. */
const MAX_STEPS = 1200;

/** The shortest way from `a` to `b` (Myers), as runs; null when it is longer than MAX_STEPS. */
function runs(a: string[], b: string[]): { op: Part["op"]; from: number; to: number }[] | null {
  let head = 0;
  while (head < a.length && head < b.length && a[head] === b[head]) head += 1;
  let tail = 0;
  while (tail < a.length - head && tail < b.length - head && a[a.length - 1 - tail] === b[b.length - 1 - tail]) tail += 1;
  const [n, m] = [a.length - head - tail, b.length - head - tail];
  const steps: Int32Array[] = [];
  const limit = Math.min(n + m, MAX_STEPS);
  // far[k]: how far into `a` the best path on diagonal k (x - y) gets with d differences.
  const far = new Int32Array(2 * limit + 3);
  const mid = limit + 1;
  let d = 0;
  search: for (; ; d += 1) {
    if (d > limit) return null;
    steps.push(far.slice(mid - d - 1, mid + d + 2));
    for (let k = -d; k <= d; k += 2) {
      let x = k === -d || (k !== d && far[mid + k - 1] < far[mid + k + 1]) ? far[mid + k + 1] : far[mid + k - 1] + 1;
      while (x < n && x - k < m && a[head + x] === b[head + x - k]) x += 1;
      far[mid + k] = x;
      if (x >= n && x - k >= m) break search;
    }
  }
  const back: { op: Part["op"]; from: number; to: number }[] = [];
  const push = (op: Part["op"], from: number, to: number) => {
    if (from === to) return;
    const last = back[back.length - 1];
    if (last?.op === op && last.from === to) last.from = from;
    else back.push({ op, from, to });
  };
  push("same", a.length - tail, a.length);
  let [x, y] = [n, m];
  for (; d > 0; d -= 1) {
    const at = (k: number) => steps[d][k + d + 1];
    const k = x - y;
    const down = k === -d || (k !== d && at(k - 1) < at(k + 1));
    const px = down ? at(k + 1) : at(k - 1);
    const py = px - (down ? k + 1 : k - 1);
    const start = down ? px : px + 1;
    push("same", head + start, head + x);
    if (down) push("new", head + py, head + py + 1);
    else push("gone", head + px, head + px + 1);
    [x, y] = [px, py];
  }
  push("same", 0, head + x);
  return back.reverse();
}

const words = (text: string) => text.match(/\s+|[\p{L}\p{N}]+(?:['’][\p{L}]+)*|[^\s\p{L}\p{N}]/gu) ?? [];

/** What makes `next` of `old`, word by word. Of a page that is read anew nobody knows how it came to be;
 * `typed` would make one stretch of all of it, and what I typed inside would land at its edge, or in the
 * middle of somebody's word. */
export function reworded(old: string, next: string): Change {
  const [a, b] = [words(old), words(next)];
  const found = runs(a, b);
  if (!found) return typed(old, next);
  const out: Change = [];
  for (const { op, from, to } of found) {
    const text = (op === "new" ? b : a).slice(from, to).join("");
    out.push(op === "new" ? text : op === "gone" ? -text.length : text.length);
  }
  // In the one order that equal changes have.
  return compose(out, next ? [next.length] : []);
}

/** The words of a stretch that changed: what stayed in it stays readable as one sentence. */
function inWords(old: string, next: string): Part[] {
  const whole: Part[] = [
    { op: "gone", text: old },
    { op: "new", text: next },
  ].filter((p) => p.text) as Part[];
  const [a, b] = [words(old), words(next)];
  const found = a.length && b.length ? runs(a, b) : null;
  if (!found) return whole;
  const parts: Part[] = found.map(({ op, from, to }) => ({ op, text: (op === "new" ? b : a).slice(from, to).join("") }));
  const kept = parts.reduce((all, p) => all + (p.op === "same" ? p.text.replace(/\s/g, "").length : 0), 0);
  // Two sentences that share a few small words are two sentences.
  if (kept < 0.4 * Math.max(old.replace(/\s/g, "").length, next.replace(/\s/g, "").length)) return whole;
  // "a b" to "c d" is one change, not two around a space.
  const out: Part[] = [];
  let [gone, fresh] = ["", ""];
  const flush = () => {
    if (gone) out.push({ op: "gone", text: gone });
    if (fresh) out.push({ op: "new", text: fresh });
    [gone, fresh] = ["", ""];
  };
  parts.forEach((p, i) => {
    if (p.op === "gone") gone += p.text;
    else if (p.op === "new") fresh += p.text;
    else if (/^\s+$/.test(p.text) && !p.text.includes("\n") && i > 0 && i < parts.length - 1) {
      gone += p.text;
      fresh += p.text;
    } else {
      flush();
      out.push(p);
    }
  });
  flush();
  return out;
}

/** From one wording of a page to the next, stretch by stretch. Empty when they say the same. */
export function wordDiff(old: string, next: string): Stretch[] {
  if (old === next) return [];
  const [a, b] = [old.split("\n"), next.split("\n")];
  const found = runs(a, b) ?? [
    { op: "gone" as const, from: 0, to: a.length },
    { op: "new" as const, from: 0, to: b.length },
  ];
  const out: Stretch[] = [];
  let [gone, fresh]: [string[], string[]] = [[], []];
  const flush = () => {
    if (gone.length || fresh.length) out.push({ parts: inWords(gone.join("\n"), fresh.join("\n")) });
    [gone, fresh] = [[], []];
  };
  for (const { op, from, to } of found) {
    if (op === "gone") gone.push(...a.slice(from, to));
    else if (op === "new") fresh.push(...b.slice(from, to));
    else {
      const filled = a.slice(from, to).filter((line) => line.trim()).length;
      // Only empty lines between two changes: the page reads on.
      if (filled === 0 && (gone.length || fresh.length) && to < a.length) {
        gone.push(...a.slice(from, to));
        fresh.push(...a.slice(from, to));
        continue;
      }
      flush();
      if (filled > 0) out.push({ same: filled });
    }
  }
  flush();
  return out;
}
