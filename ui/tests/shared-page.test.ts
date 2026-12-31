// IDEA-044: a page several windows write on at once, as each has it (sharedPage.ts), against a small room
// of its own here. The real room is crates/page-worker; ui/e2e/together.test.tsx has two windows on it.
import { expect, test } from "nsh/test";
import pairs from "../../crates/shared-text/tests/pairs.json";
import { Box, type BoxEdit, edited } from "../box";
import { SharedPage } from "../sharedPage";
import { applied, type Change, compose, inverse, moved, transform, typed } from "../together";

type Said = { t: string } & Record<string, unknown>;

/** The room's part of the talk, in as few words as it takes. */
class Room {
  text: string;
  log: { change: Change; from: number; n: number }[] = [];
  windows: Window[] = [];
  constructor(text: string) {
    this.text = text;
  }
  take(from: Window, said: Said) {
    if (said.t !== "change") return;
    let change = said.change as Change;
    for (const [i, one] of this.log.slice(said.rev as number).entries()) {
      if (one.from === from.id && one.n === said.n) return from.box.push({ t: "took", n: said.n, rev: (said.rev as number) + i + 1 });
      change = transform(one.change, change)[1];
    }
    this.text = applied(change, this.text);
    this.log.push({ change, from: from.id, n: said.n as number });
    const rev = this.log.length;
    for (const w of this.windows) if (w !== from && w.on) w.box.push({ t: "change", rev, change, conn: `c${from.id}` });
    from.box.push({ t: "took", n: said.n, rev });
  }
  join(w: Window) {
    const before = w.page.before;
    const rev = this.log.length;
    const common = { t: "page", room: "r1", version: 1, title: "T", saved: true, writes: true, there: [] };
    const missed = before && this.log.slice(before.rev).map((one, i) => (one.from === w.id ? { t: "took", rev: before.rev + i + 1, n: one.n } : { t: "change", rev: before.rev + i + 1, change: one.change }));
    w.box = [missed ? { ...common, missed } : { ...common, rev, text: this.text }];
    w.out = [];
    w.on = true;
  }
}

/** A window, with both ways to the room as slow as the test makes them. */
class Window {
  id: number;
  on = false;
  box: Said[] = [];
  out: Said[] = [];
  now = 0;
  page: SharedPage;
  constructor(room: Room, id: number) {
    this.id = id;
    this.page = new SharedPage((said) => this.out.push(JSON.parse(JSON.stringify(said))), () => {}, () => (this.now += 1000));
    room.windows.push(this);
    room.join(this);
  }
}

test("windows that type, lose the line and come back all end with the same words", () => {
  let seed = 0x5eed;
  const upto = (n: number) => {
    seed ^= seed << 13;
    seed ^= seed >>> 17;
    seed ^= seed << 5;
    return (seed >>> 0) % (n + 1);
  };
  const LETTERS = ["a", "b", " ", "\n", "é", "😀", "#"];
  for (let round = 0; round < 60; round++) {
    const room = new Room("# Lunch\n\nWe eat at noon.\n");
    const windows = [1, 2, 3].map((id) => new Window(room, id));
    const go = (w: Window) => {
      const said = w.box.shift();
      if (said) w.page.hear(said);
    };
    const settle = () => {
      for (let i = 0; i < 1000 && windows.some((w) => w.box.length || w.out.length); i++)
        for (const w of windows) {
          while (w.out.length) room.take(w, w.out.shift()!);
          while (w.box.length) go(w);
        }
    };
    settle();
    for (let i = 0; i < 150; i++) {
      const w = windows[upto(2)];
      switch (upto(7)) {
        case 0:
          if (!w.on) room.join(w);
          else if (upto(3) === 0) {
            // What is on its way is lost, both ways.
            w.on = false;
            w.box = [];
            w.out = [];
            w.page.away();
          }
          break;
        case 1:
        case 2:
          go(w);
          break;
        case 3:
          if (w.on && w.out.length) room.take(w, w.out.shift()!);
          break;
        case 4:
          upto(1) ? w.page.undo() : w.page.redo();
          break;
        default: {
          const letters = Array.from(w.page.text);
          const at = upto(letters.length);
          letters.splice(at, upto(3), ...Array.from({ length: upto(3) }, () => LETTERS[upto(6)]));
          w.page.write(letters.join(""));
        }
      }
    }
    for (const w of windows) if (!w.on) room.join(w);
    settle();
    for (const w of windows) {
      expect(w.page.text).toBe(room.text);
      expect(w.page.pending).toBe(false);
    }
  }
});

test("Undo takes back what I wrote, and leaves what the others wrote", () => {
  const room = new Room("We eat.");
  const [kim, sam] = [new Window(room, 1), new Window(room, 2)];
  const settle = () => {
    for (let i = 0; i < 20; i++)
      for (const w of [kim, sam]) {
        while (w.box.length) w.page.hear(w.box.shift()!);
        while (w.out.length) room.take(w, w.out.shift()!);
      }
  };
  settle();
  kim.page.write("We eat at noon.");
  settle();
  sam.page.write("Lunch. We eat at noon.");
  sam.page.write("Lunch. We eat at noon. Bring a coat.");
  settle();
  expect(kim.page.undo()).toBe("Lunch. We eat".length);
  settle();
  expect(sam.page.text).toBe("Lunch. We eat. Bring a coat.");
  kim.page.redo();
  settle();
  expect(sam.page.text).toBe("Lunch. We eat at noon. Bring a coat.");
  // Nothing of mine is left to take back but that.
  kim.page.undo();
  expect(kim.page.undo()).toBe(null);
});

test("the others' carets move with the text, and mine isn't sent while they follow it anyway", () => {
  const room = new Room("We eat.");
  const kim = new Window(room, 1);
  kim.page.hear(kim.box.shift()!);
  kim.page.hear({ t: "came", who: { conn: "c2", id: "u2", name: "Sam", at: null, rev: 0 } });
  kim.page.hear({ t: "at", conn: "c2", at: [3, 6], rev: 0 });
  kim.page.write("Now: We eat.");
  expect(kim.page.others[0].at).toEqual([8, 11]);
  kim.page.stand([5, 5]);
  room.take(kim, kim.out.shift()!);
  kim.page.hear(kim.box.shift()!);
  expect(kim.out).toEqual([]);
  kim.page.stand([0, 5]);
  expect(kim.out).toEqual([{ t: "at", rev: 1, at: [0, 5] }]);
  kim.page.hear({ t: "change", rev: 2, change: [12, " Soon."], conn: "c2" });
  expect(kim.page.others[0].at).toEqual([18, 18]);
  kim.page.hear({ t: "left", conn: "c2" });
  expect(kim.page.others).toEqual([]);
});

test("words from before the window was open go in beside what is there", () => {
  const room = new Room("We eat at one.");
  const kim = new Window(room, 1);
  kim.page.hear(kim.box.shift()!);
  // Kim wrote over "We eat at noon." and closed the window before it went.
  const mine = typed("We eat at noon.", "We eat at noon. Bring a coat.");
  kim.page.putIn(transform(typed("We eat at noon.", "We eat at one."), mine)[1]);
  expect(kim.page.text).toBe("We eat at one. Bring a coat.");
  kim.page.hear({ t: "no", why: "long", n: 1 });
  expect([kim.page.text, kim.page.tooLong]).toEqual(["We eat at one.", true]);
});

/** The same numbers from 0 to 1 every time, for a seed above 0. */
const random = (seed: number) => () => {
  seed ^= seed << 13;
  seed ^= seed >>> 17;
  seed ^= seed << 5;
  return (seed >>> 0) / 2 ** 32;
};

// Four hundred rounds, in four tests: one test has two seconds, and a busy machine needs more for them all.
for (const from of [0, 100, 200, 300]) test(`a box that is behind, or ahead, of the page ends with the same words, and loses nobody's (rounds ${from + 1} to ${from + 100})`, () => {
  for (let round = from; round < from + 100; round++) {
    const chance = random((round + 1) * 7919);
    const pick = (n: number) => Math.floor(chance() * n);
    const start = "Soup.\nBread.\n\nTea.";
    const room = new Room(start);
    const kim = new Window(room, 1);
    kim.page.hear(kim.box.shift()!);
    // The Editor: its text and caret, what it is asked, and what it says. Both are late.
    let [text, caret] = [start, 2];
    const asked: (BoxEdit[] | "?")[] = [];
    const says: { changed?: string; is?: string }[] = [];
    const box = new Box(start, (edits) => (asked.push(edits, "?"), true));
    kim.page.onText = (change) => box.follow(change);
    let [rev, mine, theirs, theirText] = [0, "", "", start];
    const hears = () => {
      const said = says.shift();
      if (!said) return;
      if (said.is !== undefined) return box.still(said.is);
      const typed = box.says(said.changed!);
      if (typed) kim.page.type(typed);
      if (box.waits) asked.push("?");
    };
    const does = () => {
      const what = asked.shift();
      if (!what) return;
      if (what === "?") return void says.push({ is: text });
      const now = edited(text, what);
      if (now === text) return;
      caret = moved(caret, typed(text, now), true);
      text = now;
      says.push({ changed: text });
    };
    for (let step = 0; step < 80; step++) {
      const which = chance();
      if (which < 0.3) {
        const letter = pick(8) === 0 ? "\n" : String.fromCharCode(97 + (mine.length % 26));
        mine += letter;
        text = text.slice(0, caret) + letter + text.slice(caret);
        caret++;
        says.push({ changed: text });
      } else if (which < 0.45) {
        const letter = pick(6) === 0 ? "\n" : String.fromCharCode(65 + (theirs.length % 26));
        theirs += letter;
        const at = pick(theirText.length + 1);
        kim.page.hear({ t: "change", rev: ++rev, change: [at, letter, theirText.length - at].filter((p) => p !== 0) as Change, conn: "c2" });
        theirText = theirText.slice(0, at) + letter + theirText.slice(at);
      } else if (which < 0.72) hears();
      else does();
    }
    for (let i = 0; i < 1000 && (says.length || asked.length); i++) says.length ? hears() : does();
    expect(text).toBe(kim.page.text);
    const letters = (all: string) => [...all].sort().join("");
    expect(letters(text)).toBe(letters(start + mine + theirs));
  }
});

test("Done makes a version with the last words in it, however they are on their way", () => {
  const room = new Room("Soup");
  const kim = new Window(room, 1);
  kim.page.hear(kim.box.shift()!);
  kim.out = [];
  kim.page.write("Soup f");
  kim.page.write("Soup first");
  kim.page.save();
  expect(kim.out.map((m) => m.t)).toEqual(["change"]);
  kim.page.hear({ t: "took", n: 1, rev: 1 });
  kim.page.hear({ t: "took", n: 2, rev: 2 });
  expect(kim.out.map((m) => m.t)).toEqual(["change", "change", "save"]);
  // Without a line, once it is back.
  kim.page.away();
  kim.page.save();
  expect(kim.out.length).toBe(3);
  kim.page.hear({ t: "page", room: "r1", version: 1, title: "T", saved: false, writes: true, there: [], missed: [] });
  expect(kim.out.map((m) => m.t)).toEqual(["change", "change", "save", "save"]);
});

test("the screens put changes together as the room does", () => {
  for (const p of pairs as unknown as { text: string; a: Change; b: Change; a_after: Change; b_after: Change; both: string; whole: Change; moved: [number, number][] }[]) {
    expect(transform(p.a, p.b)).toEqual([p.a_after, p.b_after]);
    expect(applied(p.b_after, applied(p.a, p.text))).toBe(p.both);
    expect(compose(p.a, p.b_after)).toEqual(p.whole);
    expect(p.moved.map((_, at) => [moved(at, p.a), moved(at, p.a, true)])).toEqual(p.moved);
    expect(applied(inverse(p.a, p.text), applied(p.a, p.text))).toBe(p.text);
  }
  expect(typed("a😀b", "a😁b")).toEqual([1, "😁", -2, 1]);
});
