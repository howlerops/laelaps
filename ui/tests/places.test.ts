// The places that comments are on (ui/places.ts): found again as the hub does it, and the way from what a
// page shows to the words it is written in, and back.
import { expect, test } from "nsh/test";
import { TextView } from "nsh/base";
import cases from "../../crates/shared-text/tests/places.json";
import { copied, inParts, marked, partOf, place, shownAs, spotAt, spotOf, toChange } from "../places";

test("words are found again as the hub finds them", () => {
  for (const c of cases as { why: string; text: string; quote: string; before: string; after: string; at?: number[] | null; many?: boolean }[]) {
    expect([c.why, place(c.text, c)]).toEqual([c.why, c.many ? "many" : (c.at ?? "gone")]);
  }
});

const PAGE = `# Who *is* it for

For **bakers**. They sell [bread](https://bread.test/a_b(c)) early.
And bread late.

1. Ten a month
1. Or **free, for** bakers

- [x] Call \`Ada\`
- bread

| Day | Bread |
|---|---|
| Mon | 12 |

\`\`\`js
bread()
\`\`\`

Tom &amp; Jerry, 2 < 3.
`;
/** What somebody selects of what the page shows, the nth time it is there. */
const select = (words: string, nth = 0) => {
  const shown = copied(shownAs(PAGE));
  let at = -1;
  for (let n = 0; n <= nth; n++) at = shown.indexOf(words, at + 1);
  if (at < 0) throw new Error(`not shown: ${words} in ${shown}`);
  return spotOf(PAGE, words, at);
};

test("what is selected is found as it is written", () => {
  const quotes: [string, number, string][] = [
    ["bakers", 0, "bakers"],
    ["bakers.", 0, "**bakers**."],
    ["bakers", 1, "bakers"],
    ["For bakers", 0, "For **bakers**"],
    ["sell bread early.\nAnd", 0, "sell [bread](https://bread.test/a_b(c)) early.\nAnd"],
    ["Who is", 0, "Who *is*"],
    ["Ten a month", 0, "Ten a month"],
    ["Call Ada", 0, "Call `Ada`"],
    ["Tom & Jerry", 0, "Tom &amp; Jerry"],
  ];
  for (const [words, nth, quote] of quotes) expect([words, select(words, nth)?.quote]).toEqual([words, quote]);
  // The one that was selected, of several.
  const breads = [0, 1, 2].map((nth) => PAGE.slice(0, place(PAGE, select("bread", nth)!)[0] as number).split("bread").length);
  expect(breads[0]! < breads[1]! && breads[1]! < breads[2]!).toBe(true);
  expect(select("bread", 1)!.before.endsWith("early.\nAnd ")).toBe(true);
  expect(spotOf(PAGE, " — ", 3)).toBe(null);
  expect(spotOf(PAGE, "not there", null)).toBe(null);
  // Over two points of a list, whose numbers are only shown.
  expect(select("a month\n2. Or free")?.quote).toBe("a month\n1. Or **free");
});

test("words to change come whole where a mark would be cut in two", () => {
  expect(toChange(PAGE, select("Or free")!).quote).toBe("Or **free, for** bakers");
  expect(toChange(PAGE, select("They")!).quote).toBe("They");
  expect(toChange(PAGE, select("bread", 0)!).quote).toBe("bread");
});

test("a page that shows something else than it says gives no wrong place", () => {
  const days = ["Mon", "Tue", "Wed"].map((day) => `${day} yes`).join("\n\n");
  const odd = `Caf&eacute; &amp; ![a drawing of the shop](https://a.test/x.png)\n\n> [!NOTE]\n> Look[^1]\n\n\`\`\`js\n1. <b>yes</b>\n\`\`\`\n\n${days}\n\n[^1]: There.\n`;
  const shown = copied(shownAs(odd));
  const wed = spotOf(odd, "yes", shown.lastIndexOf("yes"));
  // Found, or not at all; never another day's.
  if (wed) expect(wed.before.endsWith("Wed ")).toBe(true);
  expect(spotOf(odd, "Wed yes", null)?.quote).toBe("Wed yes");
  expect(spotOf(odd, "yes", null)).toBe(null);
  const fine = `![a drawing](https://a.test/x.png)\n\n> [!NOTE]\n> Look\n\n\`\`\`js\n1. <b>yes</b>\n\`\`\`\n\n${days}\n`;
  const all = copied(shownAs(fine));
  expect(spotOf(fine, "yes", all.lastIndexOf("yes"))?.before.endsWith("Wed ")).toBe(true);
  expect(json(marked(fine, [{ id: "idc_1", at: place(fine, spotOf(fine, "Wed yes", null)!) as readonly [number, number] }]))).toContain("#comment-idc_1");
});

test("a long page with many comments is searched in no time", () => {
  const page = Array.from({ length: 6000 }, (_, n) => `Line ${n}: yes, we bake bread.`).join("\n");
  const spots = Array.from({ length: 200 }, (_, n) => spotAt(page, page.indexOf(`Line ${n * 29}:`) + `Line ${n * 29}: `.length, page.indexOf(`Line ${n * 29}:`) + `Line ${n * 29}: yes`.length));
  const since = Date.now();
  const at = spots.map((spot) => place(page, spot));
  expect(at.every((one, n) => typeof one !== "string" && page.slice(0, one[0]).endsWith(`Line ${n * 29}: `))).toBe(true);
  expect(Date.now() - since < 1500).toBe(true);
});

const json = (page: unknown) => JSON.stringify(page);
test("the page is marked where comments are, and says the same", () => {
  const at = (words: string, nth = 0) => place(PAGE, select(words, nth)!) as readonly [number, number];
  const page = marked(PAGE, [{ id: "idc_1", at: at("For bakers"), title: "Bo: Cake too?" }, { id: "idc_2", at: at("bread", 0) }]);
  expect(TextView.plainText(page)).toBe(TextView.plainText(shownAs(PAGE)));
  expect(json(page).split("#comment-idc_1").length).toBe(3);
  // A link stays the link it is.
  expect(json(page).includes("#comment-idc_2")).toBe(false);
  const links: [string, string, string][] = [];
  const look = (node: any): void => {
    if (!node || typeof node !== "object") return;
    if (node.type === "link") links.push([node.url, node.content[0].type, node.title ?? ""]);
    for (const part of Object.values(node)) look(part);
  };
  look(page);
  expect(links).toEqual([["#comment-idc_1", "highlight", "Bo: Cake too?"], ["#comment-idc_1", "highlight", "Bo: Cake too?"], ["https://bread.test/a_b(c)", "highlight", ""]]);
  expect(json(marked(PAGE, []))).toBe(json(shownAs(PAGE)));
});

test("a paragraph is picked with one press", () => {
  const page = inParts(PAGE, null);
  expect(TextView.plainText(page)).toBe(TextView.plainText(shownAs(PAGE)));
  const urls = [...json(page).matchAll(/#part-\d+-\d+/g)].map((m) => m[0]);
  const parts = urls.map((url) => partOf(PAGE, url)?.quote);
  expect(parts).toEqual(["Who *is* it for", "For **bakers**. They sell [bread](https://bread.test/a_b(c)) early.\nAnd bread late.", "Ten a month", "Or **free, for** bakers", "Call `Ada`", "bread", "Tom &amp; Jerry, 2 < 3."]);
  const picked = partOf(PAGE, urls[2]!)!;
  expect(json(inParts(PAGE, picked))).toContain('{"type":"highlight","content":[{"type":"text","text":"Ten a month"}]}');
  expect(partOf("# Other", urls[2]!)).toBe(null);
});

test("what stands around the words is kept in whole letters", () => {
  const text = `${"😀".repeat(200)}x${"é".repeat(200)}`;
  const spot = spotAt(text, 400, 401);
  expect([...spot.before].length).toBe(120);
  expect(spot.before).toBe("😀".repeat(120));
  expect(spot.after).toBe("é".repeat(120));
});
