// A page that others write on at the same time (IDEA-044), as one window has it: the text on the screen,
// what of it the others don't have yet, and who else is there. The room (crates/page-worker) decides the
// order; this keeps the screen a step ahead of it, so typing never waits for the network.
//
// It knows no socket and no screen: `send` gets each message, and `hear` takes the room's
// (client-api.md §5.21, "Writing at once").

import { applied, type Change, compose, inverse, isNothing, moved, stretches, transform, typed } from "./together";
import { reworded } from "./wordDiff";

export type Caret = [number, number];
/** Somebody else who has the page open. `at`: where they are writing, or null while they read. */
export type Other = { conn: string; id: string; name: string; at: Caret | null };
type Said = { t: string } & Record<string, unknown>;

/** Between two messages of one window: fast typing goes out together. */
export const GAP_MS = 250;
/** A pause this long starts a new step for Undo. */
const STEP_MS = 1000;
const STEPS = 200;
/** What is heard so long after something was sent came after it. */
const SURE_MS = 1000;

export class SharedPage {
  text = "";
  title = "";
  /** The version of the idea it was last the same as, and whether it still is. */
  version = 0;
  saved = true;
  /** There is a page to write on: the room's, or until the room is heard, the idea's (`seed`). */
  ready = false;
  /** The room was heard. */
  opened = false;
  writes = false;
  others: Other[] = [];
  /** Why the last change didn't go: the page would be too long. */
  tooLong = false;

  /** Hears of every change of the text that wasn't typed. */
  onText: ((change: Change) => void) | null = null;

  private wantsSave = false;
  private rev = 0;
  private room = "";
  /** What the room has at `rev`. */
  private agreed = "";
  /** On its way, and what was typed since. */
  private sent: { n: number; change: Change } | null = null;
  private waiting: Change | null = null;
  private n = 0;
  private connected = false;
  private sentAt = Number.NEGATIVE_INFINITY;
  private timer: ReturnType<typeof setTimeout> | null = null;
  private caret: Caret | null = null;
  private caretSent = "null";
  /** The title I typed, until the room has it or somebody types another; whether it is on its way, and since when. */
  private titled: string | null = null;
  private titleSent = false;
  private titledAt = 0;
  /** What takes my own last steps back, and what takes that back: each made to the text as it is once
   * those after it are done. */
  private undos: Change[] = [];
  private redos: Change[] = [];
  private typedAt = Number.NEGATIVE_INFINITY;

  private readonly send: (message: Said) => void;
  /** Called after each change of anything here. */
  private readonly changed: () => void;
  private readonly now: () => number;
  constructor(send: (message: Said) => void, changed: () => void, now: () => number = Date.now) {
    this.send = send;
    this.changed = changed;
    this.now = now;
  }

  /** Words of mine that the room doesn't have. */
  get pending(): boolean {
    return !!this.sent || !!this.waiting || (this.titled !== null && !this.titleSent);
  }

  /** The page as I have it, and what the room had when I wrote it. */
  get left(): { from: string; body: string; title?: string } {
    const title = this.titled !== null && !this.titleSent ? { title: this.titled } : {};
    return { from: this.agreed, body: this.text, ...title };
  }

  /** What to ask the room for when the socket opens again: only what was missed. */
  get before(): { room: string; rev: number } | null {
    return this.opened && this.room ? { room: this.room, rev: this.rev } : null;
  }

  // ---- mine -------------------------------------------------------------------------------------

  /** The page says `text` now. */
  write(text: string): void {
    const change = typed(this.text, text);
    if (!isNothing(change)) this.type(change);
  }
  /** I typed `change`: it goes to the others. The box it was typed in has it already. */
  type(change: Change): void {
    const back = inverse(change, this.text);
    const now = this.now();
    // Letters typed in one go are one step.
    const last = this.undos[this.undos.length - 1];
    if (last && now - this.typedAt < STEP_MS && follows(change, last)) this.undos[this.undos.length - 1] = compose(back, last);
    else this.undos.push(back);
    if (this.undos.length > STEPS) this.undos.shift();
    this.redos = [];
    this.typedAt = now;
    this.mine(change);
  }

  /** Puts in `change` as mine, beside what the others wrote: words from before this window was open. */
  putIn(change: Change): void {
    if (isNothing(change)) return;
    this.undos.push(inverse(change, this.text));
    this.redos = [];
    this.mine(change);
    this.onText?.(change);
  }

  /** Takes back my own last step, and leaves what the others wrote. Answers where the caret goes. */
  undo(): number | null {
    return this.step(this.undos, this.redos);
  }
  redo(): number | null {
    return this.step(this.redos, this.undos);
  }
  private step(from: Change[], to: Change[]): number | null {
    let change = from.pop();
    // Somebody else took it out meanwhile.
    while (change && isNothing(change)) change = from.pop();
    if (!change) return null;
    to.push(inverse(change, this.text));
    this.typedAt = Number.NEGATIVE_INFINITY;
    this.mine(change);
    this.onText?.(change);
    return endOf(change);
  }

  private mine(change: Change): void {
    this.text = applied(change, this.text);
    this.others = this.others.map((o) => ({ ...o, at: o.at && movedCaret(o.at, change, true) }));
    this.waiting = this.waiting ? compose(this.waiting, change) : change;
    this.saved = false;
    this.push();
    this.changed();
  }

  name(title: string): void {
    if (title === this.title) return;
    this.title = title;
    this.titled = title;
    this.saved = false;
    this.sayTitle();
    this.changed();
  }
  private sayTitle(): void {
    this.titleSent = this.connected;
    this.titledAt = this.now();
    if (this.connected) this.send({ t: "title", title: this.titled });
  }

  /** Where I am writing: the others see it. Null when I stop. */
  stand(at: Caret | null): void {
    this.caret = at;
    this.push();
  }

  /** What I just typed goes now, not with the next letters. */
  flush(): void {
    this.sentAt = Number.NEGATIVE_INFINITY;
    if (this.timer) clearTimeout(this.timer);
    this.timer = null;
    this.push();
  }

  /** What is there becomes a version of the idea now: with the last words I typed, once they are there. */
  save(): void {
    this.wantsSave = true;
    this.flush();
  }
  /** Somebody saved past the room, for all this window knows. */
  look(): void {
    if (this.connected) this.send({ t: "look" });
  }

  private push(): void {
    if (this.timer || !this.connected || this.sent) return;
    const wait = this.sentAt + GAP_MS - this.now();
    if (wait > 0) {
      this.timer = setTimeout(() => {
        this.timer = null;
        this.push();
      }, wait);
      return;
    }
    if (this.waiting) {
      if (isNothing(this.waiting)) {
        this.waiting = null;
        return this.push();
      }
      this.sent = { n: ++this.n, change: this.waiting };
      this.waiting = null;
      this.sentAt = this.now();
      this.send({ t: "change", n: this.sent.n, rev: this.rev, change: this.sent.change });
      return;
    }
    if (this.wantsSave) {
      this.wantsSave = false;
      this.send({ t: "save" });
    }
    // While I type, the others follow my caret by what I type.
    const at = JSON.stringify(this.caret);
    if (at === this.caretSent || this.others.length === 0) return;
    this.caretSent = at;
    this.sentAt = this.now();
    this.send({ t: "at", rev: this.rev, at: this.caret });
  }

  // ---- before the room is heard -----------------------------------------------------------------

  /** The idea as the hub has it. Until the room is heard this is the page, so that a slow line keeps nobody
   * from reading or writing: what is typed goes to the room when it opens, as after a line that dropped. */
  seed(idea: { version: number; title: string; body: string }, writes: boolean): void {
    if (this.opened || (this.ready && idea.version <= this.version)) return;
    // The room has one kind of line end (crates/page-worker, room.rs).
    this.over(idea.body.replace(/\r\n?/g, "\n"), this.waiting);
    if (this.titled === null) this.title = idea.title;
    this.version = idea.version;
    this.writes = writes;
    this.ready = true;
    this.saved = !this.pending;
    this.changed();
  }

  /** What I had, `title` and `body`, is version `version` of the idea now, without the room. */
  landed(version: number, title: string, body: string): void {
    if (this.opened) return;
    const since = typed(body, this.text);
    this.agreed = body;
    this.waiting = isNothing(since) ? null : since;
    if (this.titled === title) this.titled = null;
    this.version = version;
    this.saved = !this.pending;
    this.changed();
  }

  // ---- the room's -------------------------------------------------------------------------------

  /** The socket closed: what I type stays here until it is back. */
  away(): void {
    this.connected = false;
    this.titleSent = false;
    this.others = [];
    if (this.timer) clearTimeout(this.timer);
    this.timer = null;
    this.changed();
  }

  /** Takes one message of the room. Throws where it doesn't follow what this window has: connect again. */
  hear(said: Said): void {
    let done: Change;
    // The line is alive since I sent the title, so that is there: the room answers nothing of its own to one.
    if (this.titleSent && said.t !== "page" && this.now() - this.titledAt > SURE_MS) this.titled = null;
    if (this.titled === null) this.titleSent = false;
    switch (said.t) {
      case "page":
        this.open(said);
        break;
      case "change":
        this.theirs(said.change as Change, said.rev as number, said.conn as string | undefined);
        this.saved = false;
        break;
      case "took":
        if (!this.sent || this.sent.n !== said.n) break;
        done = this.sent.change;
        this.agreed = applied(done, this.agreed);
        this.sent = null;
        this.rev = said.rev as number;
        this.tooLong = false;
        // My caret moved with what I typed, and they saw that.
        if (this.caret && !this.waiting && this.caret[0] === this.caret[1] && this.caret[0] === endOf(done)) this.caretSent = JSON.stringify(this.caret);
        this.push();
        break;
      case "no":
        if (said.why === "behind") {
          // What I typed fits nothing there. The page is read anew, and it goes in again beside it.
          this.room = "";
          throw new Error("behind");
        }
        // Too long for one page, or no longer mine to write on: what didn't go is taken back.
        if (said.why === "long") this.tooLong = true;
        else this.writes = false;
        {
          const back = typed(this.text, this.agreed);
          this.text = this.agreed;
          this.onText?.(back);
        }
        this.sent = null;
        this.waiting = null;
        this.undos = [];
        this.redos = [];
        break;
      case "title":
        this.title = String(said.title ?? "");
        this.titled = null;
        break;
      case "came":
        this.others = [...this.others, this.someone(said.who as Other & { rev: number })];
        // They haven't heard where I stand.
        this.caretSent = "null";
        this.push();
        break;
      case "left":
        this.others = this.others.filter((o) => o.conn !== said.conn);
        break;
      case "at":
        this.others = this.others.map((o) => (o.conn === said.conn ? { ...o, at: this.here(said.at as Caret | null, said.rev as number) } : o));
        break;
      case "saved":
        this.version = said.version as number;
        this.saved = !this.pending;
        break;
      case "writes":
        this.writes = said.writes === true;
        break;
    }
    this.changed();
  }

  private open(said: Said): void {
    const again = this.ready;
    this.connected = false;
    this.others = [];
    this.caretSent = "null";
    if (Array.isArray(said.missed)) {
      for (const one of said.missed as Said[]) this.hear(one);
      // It never got there: it goes again, and the room knows it by its number.
      if (this.sent) this.send({ t: "change", n: this.sent.n, rev: this.rev, change: this.sent.change });
    } else {
      const text = String(said.text ?? "");
      // Another opening of the room, or one that went on without me for long. All of what was agreed is in
      // there, and so may the last one be, though I never heard: the room says which it took of mine.
      if (this.sent) {
        const withIt = applied(this.sent.change, this.agreed);
        if (Number(said.took ?? 0) >= this.sent.n || withIt === text) this.agreed = withIt;
        else this.waiting = this.waiting ? compose(this.sent.change, this.waiting) : this.sent.change;
      }
      const left = again ? this.waiting : null;
      this.sent = null;
      this.rev = said.rev as number;
      this.over(text, left);
    }
    this.connected = true;
    this.ready = true;
    this.opened = true;
    this.room = String(said.room ?? "");
    this.version = said.version as number;
    this.saved = said.saved === true && !this.pending;
    this.writes = said.writes === true;
    const title = String(said.title ?? "");
    // What I named it meanwhile goes now.
    if (this.titled !== null && this.writes) this.title === title ? (this.titled = null) : this.sayTitle();
    else if (!again || title !== "") this.title = title;
    this.others = ((said.there ?? []) as (Other & { rev: number })[]).map((o) => this.someone(o));
    this.push();
  }

  /** The page is `text` now, and `left`, mine over what was agreed, goes in beside it. */
  private over(text: string, left: Change | null): void {
    const from = this.agreed;
    this.agreed = text;
    this.waiting = null;
    let theirs: Change;
    let now = text;
    if (left) {
      const [first, mine] = transform(reworded(from, text), left);
      theirs = first;
      now = applied(mine, text);
      this.waiting = isNothing(mine) ? null : mine;
    } else theirs = reworded(this.text, text);
    if (this.ready) this.rebase(theirs);
    this.text = now;
    this.onText?.(theirs);
  }

  private theirs(change: Change, rev: number, conn?: string): void {
    if (rev !== this.rev + 1) throw new Error("a change is missing");
    this.agreed = applied(change, this.agreed);
    this.rev = rev;
    let here = change;
    if (this.sent) {
      const both = transform(here, this.sent.change);
      here = both[0];
      this.sent = { n: this.sent.n, change: both[1] };
    }
    if (this.waiting) [here, this.waiting] = transform(here, this.waiting);
    this.text = applied(here, this.text);
    this.rebase(here);
    this.onText?.(here);
    const end = endOf(here);
    this.others = this.others.map((o) => ({ ...o, at: o.conn === conn ? [end, end] : o.at && movedCaret(o.at, here, true) }));
    if (this.caret) this.caret = movedCaret(this.caret, here, true);
  }

  /** My steps back and forth, once `change` came between. */
  private rebase(change: Change): void {
    for (const steps of [this.undos, this.redos]) {
      let theirs = change;
      for (let i = steps.length - 1; i >= 0; i--) [theirs, steps[i]] = transform(theirs, steps[i]);
    }
  }

  /** A place in the room's text, in mine. */
  private here(at: Caret | null, rev: number): Caret | null {
    if (!at || rev !== this.rev) return null;
    let now = at;
    if (this.sent) now = movedCaret(now, this.sent.change, true);
    if (this.waiting) now = movedCaret(now, this.waiting, true);
    return now;
  }
  private someone(o: Other & { rev: number }): Other {
    return { conn: o.conn, id: o.id, name: o.name, at: this.here(o.at, o.rev) };
  }
}

const movedCaret = (at: Caret, change: Change, stay: boolean): Caret => [moved(at[0], change, stay), moved(at[1], change, stay)];

/** Where a caret stands that made the change: after the last thing it did. */
function endOf(change: Change): number {
  let at = 0;
  let end = 0;
  for (const part of change) {
    if (typeof part === "string") end = at += part.length;
    else if (part > 0) at += part;
    else end = at;
  }
  return end;
}

/** Whether `change` goes on where the step that `back` takes back ended. */
function follows(change: Change, back: Change): boolean {
  const [a, b] = [stretches(change), stretches(back)];
  if (a.length !== 1 || b.length !== 1) return false;
  return a[0].from === b[0].to || a[0].to === b[0].from;
}
