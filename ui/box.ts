// The box on the screen that an idea's page is written in (IDEA-044). The Editor keeps its own text and
// caret. The page tells it what the others wrote, it tells the page what is typed in it, and each hears of
// it a moment later, so while somebody types both are always on their way. This keeps the two the same:
// what the box is asked to do is one change at a time, and it is known when it did that.

import { applied, type Change, compose, isNothing, moved, stretches, transform, typed } from "./together";

export type Position = { line: number; column: number };
export type BoxEdit = { range: { start: Position; end: Position }; text: string };

/** Places in the text as lines and columns. */
export function positions(text: string, places: number[]): Position[] {
  const starts = [0];
  for (let i = text.indexOf("\n"); i >= 0; i = text.indexOf("\n", i + 1)) starts.push(i + 1);
  return places.map((place) => {
    const at = Math.max(0, Math.min(place, text.length));
    let [low, high] = [0, starts.length - 1];
    while (low < high) {
      const mid = (low + high + 1) >> 1;
      if (starts[mid] <= at) low = mid;
      else high = mid - 1;
    }
    return { line: low, column: at - starts[low] };
  });
}
/** A line and column as a place in the text, the way the Editor reads it: past a line's end is its end. */
export function placeOf(text: string, at: Position): number {
  let start = 0;
  for (let line = 0; line < at.line; line++) {
    const next = text.indexOf("\n", start);
    if (next < 0) return text.length;
    start = next + 1;
  }
  const end = text.indexOf("\n", start);
  return Math.min(start + at.column, end < 0 ? text.length : end);
}

/** The text once the Editor made `edits` to it. */
export function edited(text: string, edits: BoxEdit[]): string {
  let out = "";
  let at = 0;
  for (const { range, text: words } of edits) {
    const from = Math.max(at, placeOf(text, range.start));
    out += text.slice(at, from) + words;
    at = Math.max(from, placeOf(text, range.end));
  }
  return out + text.slice(at);
}

/** How many letters a change puts in or takes out. */
const much = (change: Change) => change.reduce<number>((all, part) => all + (typeof part === "string" ? part.length : Math.max(0, -part)), 0);

export class Box {
  /** What the box said last. */
  text: string;
  /** What it was asked to do and hasn't said yet, as it was asked and as a change to `text`. */
  private edits: BoxEdit[] | null = null;
  private asked: Change = [];
  /** What the page changed since. */
  private rest: Change | null = null;
  /** Tells the box; false while there is none. */
  private readonly tell: (edits: BoxEdit[]) => boolean;

  constructor(text: string, tell: (edits: BoxEdit[]) => boolean) {
    this.text = text;
    this.tell = tell;
  }

  /** The page changed, and not by what was typed in the box. */
  follow(change: Change): void {
    this.rest = this.rest ? compose(this.rest, change) : change;
    this.push();
  }

  push(): void {
    if (this.edits || !this.rest) return;
    if (isNothing(this.rest)) {
      this.rest = null;
      return;
    }
    const all = stretches(this.rest);
    const at = positions(this.text, all.flatMap((s) => [s.from, s.to]));
    const edits = all.map((s, i) => ({ range: { start: at[2 * i], end: at[2 * i + 1] }, text: s.words }));
    if (!this.tell(edits)) return;
    this.edits = edits;
    this.asked = this.rest;
    this.rest = null;
  }

  /** The box says `text` now. Answers what was typed, as a change to the page as it is; null when it only
   * did what it was asked. */
  says(text: string): Change | null {
    // It did what it was asked, and maybe I typed on already: then less is new over that.
    if (this.edits) {
      const then = edited(this.text, this.edits);
      if (then === text || much(typed(then, text)) < much(typed(this.text, text))) this.did(then);
    }
    let mine = typed(this.text, text);
    this.text = text;
    if (this.edits) [this.asked, mine] = transform(this.asked, mine);
    if (this.rest) [this.rest, mine] = transform(this.rest, mine);
    return isNothing(mine) ? null : mine;
  }

  /** The box was asked for its text after the last edit: one that changed nothing is never told of. */
  still(text: string): void {
    if (this.edits && text === this.text && edited(text, this.edits) === text) this.did(text);
  }

  private did(text: string): void {
    // Where I typed on the same line meanwhile, it went in a little beside its place.
    const meant = applied(this.asked, this.text);
    if (meant !== text) {
      const right = typed(text, meant);
      this.rest = this.rest ? compose(right, this.rest) : right;
    }
    this.text = text;
    this.edits = null;
    this.push();
  }

  /** Whether the box is asked something it hasn't done. */
  get waits(): boolean {
    return !!this.edits;
  }

  /** A place in the box as one in the page. */
  place(at: Position): number {
    let place = placeOf(this.text, at);
    if (this.edits) place = moved(place, this.asked, true);
    return this.rest ? moved(place, this.rest, true) : place;
  }
}
