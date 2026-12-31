// What a change comes to, file by file (docs/ux/steps.md §5): the files worth reading, and those that
// only got the change all the others got, only moved, or were written by a tool. Plain text comparison;
// Teumi's terminal has the same rules in Rust, and both pass docs/ux/steps-examples.json.

import { lineChanges } from "./lines";
import type { Diff } from "./transcript";

export type FileKind = "read" | "same" | "moved" | "generated";

/** Lines that were taken out, and what came in their place. */
export type Hunk = { old: string[]; new: string[] };

export type FileIn = { path: string; hunks: Hunk[]; from?: string; deleted?: boolean };

/** A change that many files share: these words became those. */
export type Swap = { old: string; new: string };

export type Sorted = {
  kinds: Map<string, FileKind>;
  /** The shared swaps, the most common first. */
  swaps: Swap[];
  /** Files of kind "read" to look at before the rest. */
  first: Set<string>;
};

const GENERATED =
  /(^|\/)(Cargo\.lock|package-lock\.json|npm-shrinkwrap\.json|pnpm-lock\.yaml|yarn\.lock|bun\.lockb?|uv\.lock|poetry\.lock|Gemfile\.lock|composer\.lock|go\.sum|nsh\.lock)$|\.snap$|\.min\.(js|css)$|(^|\/)(dist|vendor|generated|node_modules)\//;
const FIRST =
  /(^|\/)(Cargo\.toml|package\.json|pyproject\.toml|requirements[^/]*\.txt|go\.mod|Gemfile|Dockerfile[^/]*|docker-compose[^/]*|wrangler\.(toml|jsonc?)|install\.sh|\.env[^/]*)$|(^|\/)\.github\/|(^|\/)\.gitlab-ci\.yml$|(^|\/)migrations?\//;

export const isGenerated = (path: string) => GENERATED.test(path);
/** Whether a file of this name can do harm out of proportion to its size: CI, packages, containers, migrations. */
export const looksFirst = (path: string) => FIRST.test(path);

/** At least this many files, and this share of all, make a swap a shared one. */
const SHARED_FILES = 8;
const SHARED_PART = 0.15;
/** A line longer than this many words is not compared word by word. */
const MAX_WORDS = 400;

const words = (line: string) => line.match(/[A-Za-z]+|[0-9]+|\s+|[^A-Za-z0-9\s]/gu) ?? [];
/** A line without what a formatter moves: spaces, commas and line-joining backslashes. */
const squash = (line: string) => line.replace(/[\s,\\]/g, "");

/** The runs of words that differ between two lines, or null when they are too long to compare. */
function swapsOf(before: string, after: string): Swap[] | null {
  const a = words(before);
  const b = words(after);
  if (a.length > MAX_WORDS || b.length > MAX_WORDS) return null;
  let head = 0;
  while (head < a.length && head < b.length && a[head] === b[head]) head += 1;
  let endA = a.length;
  let endB = b.length;
  while (endA > head && endB > head && a[endA - 1] === b[endB - 1]) {
    endA -= 1;
    endB -= 1;
  }
  const x = a.slice(head, endA);
  const y = b.slice(head, endB);
  const lcs = Array.from({ length: x.length + 1 }, () => new Array<number>(y.length + 1).fill(0));
  for (let i = x.length - 1; i >= 0; i -= 1)
    for (let j = y.length - 1; j >= 0; j -= 1) lcs[i]![j] = x[i] === y[j] ? lcs[i + 1]![j + 1]! + 1 : Math.max(lcs[i + 1]![j]!, lcs[i]![j + 1]!);
  const out: Swap[] = [];
  let swap: Swap = { old: "", new: "" };
  const close = () => {
    if (swap.old || swap.new) out.push(swap);
    swap = { old: "", new: "" };
  };
  let i = 0;
  let j = 0;
  while (i < x.length || j < y.length) {
    if (i < x.length && j < y.length && x[i] === y[j]) {
      close();
      i += 1;
      j += 1;
    } else if (i < x.length && (j >= y.length || lcs[i + 1]![j]! >= lcs[i]![j + 1]!)) swap.old += x[i++]!;
    else swap.new += y[j++]!;
  }
  close();
  return out;
}

/** The swaps in a hunk, worked out once: a hunk never changes, and the files are sorted again as more come. */
const found = new WeakMap<Hunk, Swap[]>();
function swapsIn(hunk: Hunk): Swap[] {
  const known = found.get(hunk);
  if (known) return known;
  const out =
    hunk.old.length === hunk.new.length ?
      hunk.old.flatMap((line, at) => (swapsOf(line, hunk.new[at]!) ?? []).filter((swap) => /\w/.test(swap.old) && /\w/.test(swap.new)))
    : [];
  found.set(hunk, out);
  return out;
}

/** The swaps that enough files share, the most common first. A swap has words on both sides. */
export function sharedSwaps(files: FileIn[]): Swap[] {
  const count = new Map<string, { swap: Swap; files: number }>();
  for (const file of files) {
    const mine = new Map<string, Swap>();
    for (const hunk of file.hunks) for (const swap of swapsIn(hunk)) mine.set(JSON.stringify([swap.old, swap.new]), swap);
    for (const [key, swap] of mine) count.set(key, { swap, files: (count.get(key)?.files ?? 0) + 1 });
  }
  // A file named with none of its lines (Teumi names up to 2,000 a step, and sends 20) can't show a swap either way.
  const enough = Math.max(SHARED_FILES, files.filter((file) => file.hunks.length > 0 || file.deleted || file.from).length * SHARED_PART);
  return [...count.values()].filter((c) => c.files >= enough).sort((a, b) => b.files - a.files || (a.swap.old < b.swap.old ? -1 : 1)).map((c) => c.swap);
}

const swapped = (line: string, longestFirst: Swap[]) => longestFirst.reduce((text, swap) => text.split(swap.old).join(swap.new), line);
const longest = (swaps: Swap[]) => [...swaps].sort((a, b) => b.old.length - a.old.length);

/** What is left of a hunk once the shared swaps are out: null when they were all of it. */
export function withoutShared(hunk: Hunk, swaps: Swap[]): Hunk | null {
  if (swaps.length === 0) return hunk;
  const by = longest(swaps);
  if (squash(swapped(hunk.old.join(""), by)) === squash(hunk.new.join(""))) return null;
  const came = new Map<string, number>();
  for (const line of hunk.new) came.set(squash(line), (came.get(squash(line)) ?? 0) + 1);
  const old = hunk.old.filter((line) => {
    const key = squash(swapped(line, by));
    const n = came.get(key) ?? 0;
    if (n === 0) return true;
    came.set(key, n - 1);
    return false;
  });
  const next = [...hunk.new].reverse().filter((line) => {
    const key = squash(line);
    const n = came.get(key) ?? 0;
    if (n === 0) return false;
    came.set(key, n - 1);
    return true;
  }).reverse();
  return old.length + next.length > 0 ? { old, new: next } : null;
}

/** Each file's kind. The first that fits: generated, moved, same change, to read. */
export function sortFiles(files: FileIn[]): Sorted {
  const swaps = sharedSwaps(files);
  const kinds = new Map<string, FileKind>();
  const first = new Set<string>();
  for (const file of files) {
    const kind: FileKind =
      file.deleted ? "read"
      : isGenerated(file.path) ? "generated"
      : file.hunks.length === 0 && file.from ? "moved"
      : swaps.length > 0 && file.hunks.length > 0 && onlyShared(file, swaps) ? "same"
      : "read";
    kinds.set(file.path, kind);
    if (kind === "read" && (file.deleted || looksFirst(file.path))) first.add(file.path);
  }
  return { kinds, swaps, first };
}

/** Whether the shared swaps are all a file got, give or take line breaks and the order of its lines. */
function onlyShared(file: FileIn, swaps: Swap[]): boolean {
  const by = longest(swaps);
  const left = new Map<string, number>();
  const add = (key: string, n: number) => {
    const sum = (left.get(key) ?? 0) + n;
    if (sum === 0) left.delete(key);
    else left.set(key, sum);
  };
  for (const hunk of file.hunks) {
    if (squash(swapped(hunk.old.join(""), by)) === squash(hunk.new.join(""))) continue;
    for (const line of hunk.old) add(squash(swapped(line, by)), 1);
    for (const line of hunk.new) add(squash(line), -1);
  }
  return left.size === 0;
}

const cut = (text: string) => (text === "" ? [] : (text.endsWith("\n") ? text.slice(0, -1) : text).split("\n"));

/** The hunks of an edit: only lines that changed, no lines around them. */
export function hunksOf(diff: Pick<Diff, "oldText" | "newText">): Hunk[] {
  const a = cut(diff.oldText ?? "");
  const b = cut(diff.newText);
  return lineChanges(a, b).map((change) => ({ old: a.slice(change.from, change.to), new: b.slice(change.at, change.end) }));
}

/** The folder a file is listed under: its first two, its only one, or none. */
export function folderOf(path: string): string {
  const parts = path.split("/");
  return parts.length > 2 ? `${parts[0]}/${parts[1]}` : parts.length === 2 ? parts[0]! : "";
}

// ---- moved files ------------------------------------------------------------------------------

/** Two files share at least this part of the longer one's text to be one file that moved. */
const MOVED_PART = 0.5;
/** A text of fewer lines says little: it moved only if it is the same, under the same name. */
const MOVED_LINES = 5;

export type Gone = { path: string; text: string };
const nameOf = (path: string) => path.slice(path.lastIndexOf("/") + 1);
const told = (text: string) => cut(text).map((line) => line.trim()).filter((line) => line !== "");

/** Which new file each deleted one became: agents tell of a move as a file that went and one that came. Each
 * is in one pair at most, the likest first; of equals, the one that kept its name, then the nearer path. */
export function movedPairs(gone: Gone[], came: Gone[]): Map<string, string> {
  const lines = came.map((file) => told(file.text));
  const long = (list: string[]) => list.reduce((n, line) => n + line.length, 0);
  const sizes = lines.map(long);
  /** Where each line stands, so that only files with a line in common are compared. */
  const places = new Map<string, Map<number, number>>();
  lines.forEach((list, i) => {
    for (const line of list) {
      const at = places.get(line) ?? new Map<number, number>();
      at.set(i, (at.get(i) ?? 0) + 1);
      places.set(line, at);
    }
  });
  const pairs: { from: string; to: string; part: number; name: boolean; near: number }[] = [];
  for (const file of gone) {
    const mine = told(file.text);
    const size = long(mine);
    if (size === 0) continue;
    const counts = new Map<string, number>();
    for (const line of mine) counts.set(line, (counts.get(line) ?? 0) + 1);
    const shared = new Map<number, number>();
    for (const [line, n] of counts) for (const [i, m] of places.get(line) ?? []) shared.set(i, (shared.get(i) ?? 0) + line.length * Math.min(n, m));
    for (const [i, n] of shared) {
      const part = n / Math.max(size, sizes[i]!);
      const to = came[i]!.path;
      const name = nameOf(file.path) === nameOf(to);
      if (part < MOVED_PART || (Math.min(mine.length, lines[i]!.length) < MOVED_LINES && !(name && came[i]!.text === file.text))) continue;
      const a = file.path.split("/").reverse();
      const b = to.split("/").reverse();
      const apart = a.findIndex((folder, k) => folder !== b[k]);
      pairs.push({ from: file.path, to, part, name, near: apart < 0 ? a.length : apart });
    }
  }
  pairs.sort((x, y) => y.part - x.part || Number(y.name) - Number(x.name) || y.near - x.near || (x.from + x.to < y.from + y.to ? -1 : 1));
  const out = new Map<string, string>();
  const taken = new Set<string>();
  for (const { from, to } of pairs) {
    if (out.has(from) || taken.has(to)) continue;
    out.set(from, to);
    taken.add(to);
  }
  return out;
}
