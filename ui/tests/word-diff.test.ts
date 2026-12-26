// What changed between two wordings of a page (ui/wordDiff.ts).
import { expect, test } from "nsh/test";
import { type Part, type Stretch, wordDiff } from "../wordDiff";

const plain = (found: Stretch[]) => found.map((s) => ("same" in s ? `=${s.same}` : s.parts.map((p) => (p.op === "same" ? p.text : p.op === "gone" ? `[-${p.text}]` : `[+${p.text}]`)).join("")));
/** Both wordings, read back out of the parts. */
const both = (found: Stretch[]) => {
  const parts = found.flatMap((s) => ("parts" in s ? s.parts : []));
  const say = (op: Part["op"]) => parts.filter((p) => p.op === "same" || p.op === op).map((p) => p.text).join("");
  return [say("gone"), say("new")];
};

test("the words that changed are marked, and the paragraphs that did not are counted", () => {
  const old = "# Plan\n\nWe charge $20 a month.\n\nIt starts in May.\n\nDone.";
  const next = "# Plan\n\nWe charge $25 a month.\n\nIt starts in May.\n\nDone.\n\nCall Bo.";
  expect(plain(wordDiff(old, next))).toEqual(["=1", "We charge $[-20][+25] a month.", "=2", "[+\nCall Bo.]"]);
  expect(wordDiff(old, old)).toEqual([]);
});

test("changed words in a row are one change, and another sentence is another sentence", () => {
  expect(plain(wordDiff("It sells small red apples.", "It sells big green apples."))).toEqual(["It sells [-small red][+big green] apples."]);
  expect(plain(wordDiff("The first of the plans.", "Nobody will ask for the moon again."))).toEqual(["[-The first of the plans.][+Nobody will ask for the moon again.]"]);
  expect(plain(wordDiff("", "Words."))).toEqual(["[+Words.]"]);
  expect(plain(wordDiff("Words.", ""))).toEqual(["[-Words.]"]);
  expect(plain(wordDiff("Zoë's café", "Zoë's cafés"))).toEqual(["Zoë's [-café][+cafés]"]);
});

test("nothing is lost, whatever changed", () => {
  let seed = 7;
  const roll = (n: number) => (seed = (seed * 48271) % 2147483647) % n;
  const text = () => Array.from({ length: roll(12) }, () => ["a b c", "a x c", "", "b", "long words here", "c c"][roll(6)]).join("\n");
  for (let i = 0; i < 400; i += 1) {
    const [old, next] = [text(), text()];
    const found = wordDiff(old, next);
    const [was, is] = both(found);
    // Unchanged paragraphs are only counted, so what is left must be part of each wording.
    const strip = (s: string) => s.replace(/\s/g, "");
    const inOrder = (small: string, big: string) => [...big].reduce((at, letter) => (letter === small[at] ? at + 1 : at), 0) === small.length;
    if (!inOrder(strip(was), strip(old)) || !inOrder(strip(is), strip(next))) throw new Error(JSON.stringify({ old, next, found }));
    const same = found.reduce((n, s) => n + ("same" in s ? s.same : 0), 0);
    const filled = (s: string) => s.split("\n").filter((l) => l.trim()).length;
    if (filled(was) > filled(old) || (found.length === 0) !== (old === next) || same > filled(old)) throw new Error(JSON.stringify({ old, next, found }));
  }
});

test("a page of 256 KB that was written anew is told apart at once", () => {
  const page = (word: string) => Array.from({ length: 5000 }, (_, i) => `${word} ${i} and some more words to fill the line`).join("\n");
  const start = Date.now();
  expect(wordDiff(page("one"), page("two")).length).toBe(1);
  expect(wordDiff(page("one"), page("one").replace("one 2500 ", "six 2500 ")).length).toBe(3);
  expect(Date.now() - start < 3000).toBe(true);
});
