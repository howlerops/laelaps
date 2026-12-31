// One text that several people write at once (IDEA-044): changes, and how two made at the same time go
// together. The same thing as crates/shared-text, which the page's room uses; tests/pairs.json there
// holds both to the same answers.
//
// A change says what becomes of a whole text from its start to its end: n keeps so many UTF-16 units,
// -n drops them, and a string goes in.

export type Change = (number | string)[];

const keep = (c: Change, n: number) => {
  const last = c[c.length - 1];
  if (n <= 0) return;
  if (typeof last === "number" && last > 0) c[c.length - 1] = last + n;
  else c.push(n);
};
const drop = (c: Change, n: number) => {
  const last = c[c.length - 1];
  if (n <= 0) return;
  if (typeof last === "number" && last < 0) c[c.length - 1] = last - n;
  else c.push(-n);
};
/** What goes in stands before what is dropped at the same place, so that equal changes are equal. */
const put = (c: Change, words: string) => {
  if (!words) return;
  const last = c[c.length - 1];
  const at = typeof last === "number" && last < 0 ? c.length - 1 : c.length;
  const before = c[at - 1];
  if (typeof before === "string") c[at - 1] = before + words;
  else c.splice(at, 0, words);
};

export const isNothing = (c: Change) => c.every((part) => typeof part === "number" && part > 0);

/** The text after a change; throws where it isn't one of this text. */
export function applied(change: Change, text: string): string {
  let at = 0;
  let out = "";
  for (const part of change) {
    if (typeof part === "string") out += part;
    else if (part > 0) {
      out += text.slice(at, at + part);
      at += part;
    } else at -= part;
  }
  if (at !== text.length) throw new Error("a change of another text");
  return out;
}

/** A change's parts, taken in pieces of any length. */
class Pieces {
  private i = 0;
  private parts: Change;
  now: number | string | undefined;
  constructor(parts: Change) {
    this.parts = parts;
    this.now = parts[0];
  }
  next() {
    this.now = this.parts[++this.i];
  }
  /** Takes `n` units of what is left of this part. */
  take(n: number) {
    const now = this.now;
    if (typeof now === "string") now.length > n ? (this.now = now.slice(n)) : this.next();
    else if (now === undefined || Math.abs(now) <= n) this.next();
    else this.now = now > 0 ? now - n : now + n;
  }
}

/** Two changes of the same text, each rewritten to come after the other. Where both put something in at
 * the same place, `first`'s stands first. */
export function transform(first: Change, second: Change): [Change, Change] {
  const [a, b] = [new Pieces(first), new Pieces(second)];
  const [aAfter, bAfter]: [Change, Change] = [[], []];
  for (;;) {
    if (typeof a.now === "string") {
      put(aAfter, a.now);
      keep(bAfter, a.now.length);
      a.next();
    } else if (typeof b.now === "string") {
      keep(aAfter, b.now.length);
      put(bAfter, b.now);
      b.next();
    } else if (a.now === undefined && b.now === undefined) return [aAfter, bAfter];
    else if (a.now === undefined || b.now === undefined) throw new Error("changes of two texts");
    else {
      const n = Math.min(Math.abs(a.now), Math.abs(b.now));
      if (a.now > 0 && b.now > 0) {
        keep(aAfter, n);
        keep(bAfter, n);
      } else if (b.now > 0) drop(aAfter, n);
      else if (a.now > 0) drop(bAfter, n);
      a.take(n);
      b.take(n);
    }
  }
}

/** `first` and then `second` as one change. */
export function compose(first: Change, second: Change): Change {
  const [a, b] = [new Pieces(first), new Pieces(second)];
  const out: Change = [];
  for (;;) {
    if (typeof a.now === "number" && a.now < 0) {
      drop(out, -a.now);
      a.next();
    } else if (typeof b.now === "string") {
      put(out, b.now);
      b.next();
    } else if (a.now === undefined && b.now === undefined) return out;
    else if (a.now === undefined || b.now === undefined) throw new Error("changes that don't follow");
    else {
      const n = Math.min(typeof a.now === "string" ? a.now.length : a.now, Math.abs(b.now));
      if (typeof a.now === "string") {
        if (b.now > 0) put(out, a.now.slice(0, n));
      } else if (b.now > 0) keep(out, n);
      else drop(out, n);
      a.take(n);
      b.take(n);
    }
  }
}

/** The change that takes `change`, made to `text`, back. */
export function inverse(change: Change, text: string): Change {
  const out: Change = [];
  let at = 0;
  for (const part of change) {
    if (typeof part === "string") drop(out, part.length);
    else if (part > 0) {
      keep(out, part);
      at += part;
    } else {
      put(out, text.slice(at, at - part));
      at -= part;
    }
  }
  return out;
}

/** Where a caret at `at` stands after `change`. What goes in right at it pushes it on, unless `stay`. */
export function moved(at: number, change: Change, stay = false): number {
  let old = 0;
  let now = 0;
  for (const part of change) {
    if (typeof part === "string") {
      if (old === at && stay) return now;
      now += part.length;
    } else if (part > 0) {
      if (at < old + part) return now + (at - old);
      old += part;
      now += part;
    } else {
      if (at < old - part) return now;
      old -= part;
    }
  }
  return now;
}

/** Whether a character that takes two units would be cut at `at`. */
const inside = (text: string, at: number) => {
  const [before, after] = [text.charCodeAt(at - 1), text.charCodeAt(at)];
  return before >= 0xd800 && before < 0xdc00 && after >= 0xdc00 && after < 0xe000;
};

/** What a person did to a box: one stretch of it became another. */
export function typed(old: string, now: string): Change {
  const most = Math.min(old.length, now.length);
  let head = 0;
  while (head < most && old[head] === now[head]) head++;
  while (head > 0 && (inside(old, head) || inside(now, head))) head--;
  let tail = 0;
  while (tail < most - head && old[old.length - 1 - tail] === now[now.length - 1 - tail]) tail++;
  while (tail > 0 && (inside(old, old.length - tail) || inside(now, now.length - tail))) tail--;
  const out: Change = [];
  keep(out, head);
  put(out, now.slice(head, now.length - tail));
  drop(out, old.length - head - tail);
  keep(out, tail);
  return out;
}

/** A change as the stretches of the old text it replaces, in order. */
export function stretches(change: Change): { from: number; to: number; words: string }[] {
  const out: { from: number; to: number; words: string }[] = [];
  let at = 0;
  let open: { from: number; to: number; words: string } | null = null;
  for (const part of change) {
    if (typeof part === "number" && part > 0) {
      at += part;
      open = null;
      continue;
    }
    if (!open) out.push((open = { from: at, to: at, words: "" }));
    if (typeof part === "string") open.words += part;
    else open.to = at -= part;
  }
  return out;
}
