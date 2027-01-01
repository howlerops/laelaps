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
  /** The last change it took of each window, which it knows after it forgot the rest. */
  took = new Map<number, number>();
  opening = 1;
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
    this.took.set(from.id, said.n as number);
    this.log.push({ change, from: from.id, n: said.n as number });
    const rev = this.log.length;
    for (const w of this.windows) if (w !== from && w.on) w.box.push({ t: "change", rev, change, conn: `c${from.id}` });
    from.box.push({ t: "took", n: said.n, rev });
  }
  /** Everybody left, and it opens again with the words that were saved. */
  forget() {
    this.log = [];
    this.opening++;
  }
  join(w: Window) {
    const before = w.page.before;
    const rev = this.log.length;
    const common = { t: "page", room: `r${this.opening}`, version: 1, title: "T", saved: true, writes: true, there: [] };
    const missed = before && before.room === `r${this.opening}` && this.log.slice(before.rev).map((one, i) => (one.from === w.id ? { t: "took", rev: before.rev + i + 1, n: one.n } : { t: "change", rev: before.rev + i + 1, change: one.change }));
    w.box = [missed ? { ...common, missed } : { ...common, rev, text: this.text, took: this.took.get(w.id) ?? 0 }];
    w.out = [];
    w.on = true;
  }
}

/** The idea as it was read, which is the page until the room is heard. */
const seeded = (version: number, body: string, title = "T") => ({ version, title, body });

/** A window, with both ways to the room as slow as the test makes them. */
class Window {
  id: number;
  on = false;
  box: Said[] = [];
  out: Said[] = [];
  now = 0;
  page: SharedPage;
  constructor(room: Room, id: number, joins = true) {
    this.id = id;
    this.page = new SharedPage((said) => this.out.push(JSON.parse(JSON.stringify(said))), () => {}, () => (this.now += 1000));
    room.windows.push(this);
    if (joins) room.join(this);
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
    // The line of one comes late: it writes on the idea as it was read, which may be older or newer by then.
    const late = new Window(room, 4, false);
    late.page.seed(seeded(1, "# Lunch\n\nWe eat at one.\n"), true);
    windows.push(late);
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
      const w = windows[upto(3)];
      switch (upto(7)) {
        case 0:
          if (!w.on && !w.page.opened && upto(1)) w.page.seed(seeded(w.page.version + 1, room.text), true);
          else if (!w.on) room.join(w);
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

test("a page written on before the room is heard: the words, the title and Undo go on from there", () => {
  const room = new Room("We eat at noon.");
  const kim = new Window(room, 1);
  const sam = new Window(room, 2, false);
  const settle = () => {
    for (let i = 0; i < 20; i++)
      for (const w of [kim, sam]) {
        while (w.box.length) w.page.hear(w.box.shift()!);
        while (w.out.length) room.take(w, w.out.shift()!);
      }
  };
  settle();
  const heard: string[] = [];
  let box = "We eat at noon.";
  sam.page.seed(seeded(1, "We eat at noon."), true);
  sam.page.onText = (change) => heard.push((box = applied(change, box)));
  expect([sam.page.ready, sam.page.opened, sam.page.writes, sam.page.pending]).toEqual([true, false, true, false]);
  sam.page.write("We eat at noon. Ten people.");
  box = sam.page.text;
  sam.page.name("Friday");
  expect(sam.page.left).toEqual({ from: "We eat at noon.", body: "We eat at noon. Ten people.", title: "Friday" });
  // A version somebody saved meanwhile goes in beside it, and an older one changes nothing.
  sam.page.seed(seeded(2, "Lunch. We eat at noon.", "Thursday"), true);
  sam.page.seed(seeded(1, "Old."), true);
  expect([sam.page.text, sam.page.title, sam.page.version]).toEqual(["Lunch. We eat at noon. Ten people.", "Friday", 2]);
  kim.page.write("Lunch. We eat at noon. Bring a coat.");
  settle();
  room.join(sam);
  sam.page.hear(sam.box.shift()!);
  expect(sam.out.some((said) => said.t === "title" && said.title === "Friday")).toBe(true);
  settle();
  expect(sam.page.pending).toBe(false);
  expect(room.text).toContain("Ten people.");
  expect([kim.page.text, sam.page.text, box]).toEqual([room.text, room.text, room.text]);
  sam.page.undo();
  settle();
  expect(room.text).toBe("Lunch. We eat at noon. Bring a coat.");
});

test("a page saved without the room is not there twice once the room is heard", () => {
  const sam = new Window(new Room(""), 1, false);
  sam.page.seed(seeded(1, "We eat."), true);
  sam.page.write("We eat at noon.");
  sam.page.name("Friday");
  // Typed while it was being saved.
  sam.page.write("We eat at noon. Soup.");
  sam.page.landed(2, "Friday", "We eat at noon.");
  expect([sam.page.version, sam.page.pending]).toEqual([2, true]);
  sam.page.landed(3, "Friday", "We eat at noon. Soup.");
  expect(sam.page.pending).toBe(false);
  new Room("We eat at noon. Soup.").join(sam);
  sam.page.hear(sam.box.shift()!);
  expect([sam.page.text, sam.page.pending, sam.out.length]).toEqual(["We eat at noon. Soup.", false, 0]);
});

test("a title whose way there was cut goes again, and one that got there doesn't", () => {
  const sam = new Window(new Room("We eat."), 1);
  const page = () => ({ t: "page", room: "r1", version: 1, title: "T", saved: true, writes: true, there: [], rev: 0, text: "We eat." });
  sam.page.hear(sam.box.shift()!);
  sam.page.name("Friday");
  expect(sam.page.pending).toBe(false);
  sam.page.away();
  expect(sam.page.pending).toBe(true);
  sam.out = [];
  sam.page.hear(page());
  expect([sam.page.title, sam.out]).toEqual(["Friday", [{ t: "title", title: "Friday" }]]);
  // Something is heard since: it is there, and what somebody named it after that stays.
  sam.page.hear({ t: "pong" });
  sam.page.hear({ t: "pong" });
  sam.page.away();
  sam.out = [];
  sam.page.hear({ ...page(), title: "Saturday" });
  expect([sam.page.title, sam.out]).toEqual(["Saturday", []]);
});

test("with lines that drop and come back, every word of everybody is there, and there once", () => {
  let seed = 0xbeef;
  const upto = (n: number) => {
    seed ^= seed << 13;
    seed ^= seed >>> 17;
    seed ^= seed << 5;
    return (seed >>> 0) % (n + 1);
  };
  for (let round = 0; round < 80; round++) {
    const room = new Room("Start ");
    const windows = [1, 2].map((id) => new Window(room, id));
    // There is nothing to write on before a window has the page.
    for (const w of windows) w.page.hear(w.box.shift()!);
    const late = new Window(room, 3, false);
    late.page.seed(seeded(1, "Start "), true);
    windows.push(late);
    const all: string[] = [];
    const drop = (w: Window) => {
      // What is on its way is lost, both ways: a word the room had, and the answer that says so, too.
      w.on = false;
      w.box = [];
      w.out = [];
      w.page.away();
    };
    for (let i = 0; i < 120; i++) {
      const w = windows[upto(2)];
      const does = upto(9);
      if (does === 0 && upto(5) === 0) {
        // Everybody is away for a while.
        for (const one of windows) if (one.on) drop(one);
        room.forget();
      } else if (does === 0) w.on ? drop(w) : room.join(w);
      else if (does <= 3 && w.box.length) w.page.hear(w.box.shift()!);
      else if (does <= 6 && w.on && w.out.length) room.take(w, w.out.shift()!);
      else if (does > 7) {
        // A word of its own, put in between two others.
        const word = `${w.id}x${all.length} `;
        const places = [0, ...[...w.page.text.matchAll(/ /g)].map((found) => found.index! + 1)];
        const at = places[upto(places.length - 1)];
        w.page.type([at, word, w.page.text.length - at].filter((part) => part !== 0));
        all.push(word);
      }
    }
    for (const w of windows) if (!w.on) room.join(w);
    for (let i = 0; i < 1000 && windows.some((w) => w.box.length || w.out.length); i++)
      for (const w of windows) {
        while (w.out.length) room.take(w, w.out.shift()!);
        while (w.box.length) w.page.hear(w.box.shift()!);
      }
    for (const w of windows) expect([w.page.text, w.page.pending]).toEqual([room.text, false]);
    expect((room.text.match(/\S+/g) ?? []).sort()).toEqual(["Start", ...all.map((word) => word.trim())].sort());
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
