// Going back to an earlier wording, and undoing Teumi's last change (ui/screens/Wordings.tsx), against a
// stub hub that keeps every wording as the hub does.
import { expect, open, test } from "nsh/test";

const ID = "https://hub.test/v1/ideas/id_1";
const ADA = { id: "u", name: "Ada" };
const BO = { id: "u2", name: "Bo" };
const TEUMI = { ...ADA, agent: "teumi" };
type By = typeof ADA & { agent?: string };
type Wording = { id: string; number: number | null; base: number; title: string; body: string; by: By; created_at_ms: number; deleted: unknown };
type Req = { method: string; url: string; body?: string | null };

const start = async (first: [By, string][], size = { width: 900, height: 900 }) => {
  const all: Wording[] = [];
  const add = (by: By, body: string, title = "Pricing") => all.push({ id: `iv_${all.length + 1}`, number: all.length + 1, base: all.length, title, body, by, created_at_ms: Date.now(), deleted: null });
  for (const [by, body] of first) add(by, body);
  const newest = () => all.filter((w) => !w.deleted).at(-1)!;
  const now = () => ({ id: "id_1", title: newest().title, body: newest().body, version: newest().number, version_id: newest().id, by: newest().by, created_at_ms: 1, updated_at_ms: newest().created_at_ms });
  let late: (() => void) | null = null;
  const network = {
    [`GET ${ID}`]: () => ({ body: now() }),
    [`GET ${ID}/versions`]: () => ({ body: { versions: [...all].reverse().map((w) => ({ ...w, body: undefined })), next: null } }),
    [`GET ${ID}/versions/*`]: (r: Req) => ({ body: all.find((w) => r.url.endsWith(`/${w.id}`)) }),
    [`POST ${ID}/versions`]: (r: Req) => {
      late?.();
      late = null;
      const { base, title, body } = JSON.parse(r.body ?? "{}");
      if (base !== newest().number) return { status: 409, body: { error: "conflict", message: "no", kept: {}, idea: now() } };
      add(ADA, body, title);
      return { body: now() };
    },
  };
  const app = await open("./WordingsAlone.tsx", { network: network as never, ...size });
  await app.waitFor("id:wording-iv_1");
  const says = (words: string) => app.waitUntil(() => app.texts().some((t) => t.includes(words)));
  return { app, all, add, says, justBefore: (then: () => void) => void (late = then) };
};

test("Teumi's last change is undone, and the undo is undone", async () => {
  const { app, all, says } = await start([[ADA, "It costs $20."], [TEUMI, "It costs $25."]]);
  await says("Teumi changed this page just now.");
  await app.press("id:last-change-undo");
  await says("Undone. The page says what it said before.");
  expect(all.map((w) => w.body)).toEqual(["It costs $20.", "It costs $25.", "It costs $20."]);
  await app.press("id:last-change-undo");
  await app.waitUntil(() => all.length === 4);
  expect(all.at(-1)!.body).toBe("It costs $25.");
  await says("Undone.");
});

test("what somebody saved since stays, and the older wording is offered instead", async () => {
  const { app, all, add, says } = await start([[ADA, "It costs $20."], [TEUMI, "It costs $25."]]);
  add(BO, "It costs $25. Call me.");
  await app.press("id:last-change-undo");
  await says("Bo saved something newer since, so nothing was undone.");
  expect(all.length).toBe(3);
  await app.press("id:last-change-older");
  await app.waitFor("id:wording-text");
  await says("Version 1 · By you");
});

test("a save that lands at the same moment wins, and both are kept", async () => {
  const { app, all, add, says, justBefore } = await start([[ADA, "One."], [ADA, "Two."]]);
  await app.press("id:wording-iv_1");
  await app.waitFor("id:wording-text");
  justBefore(() => add(BO, "Two and a half."));
  await app.press("id:wording-back");
  await says("Bo just saved something newer, so the page stays as it is. Read that first.");
  expect(all.at(-1)!.body).toBe("Two and a half.");
});

test("words that somebody deleted for good do not come back by an open page", async () => {
  const { app, all, says } = await start([[ADA, "A key: abc."], [ADA, "Two."]]);
  await app.press("id:wording-iv_1");
  await app.waitFor("id:wording-text");
  Object.assign(all[0], { title: "", body: "", deleted: { by: BO, at_ms: Date.now() } });
  await app.press("id:wording-back");
  await says("Somebody just deleted these words for good, so the page stays as it is.");
  expect(all.length).toBe(2);
});

for (const size of [{ width: 900, height: 900 }, { width: 390, height: 844 }]) {
  test(`at ${size.width} points: what changed reads as sentences, and an old wording becomes the page`, async () => {
    const { app, all, says } = await start([[ADA, "It costs $20.\n\nCall Bo."], [TEUMI, "It costs $25.\n\nCall Bo."], [BO, "Something else."]], size);
    expect(app.texts()).toContain("Version 3, the page now");
    expect(app.shows("id:last-change")).toBe(false);
    await app.press("id:wording-iv_2");
    await app.press("id:wording-changes");
    await app.waitFor("id:changes");
    await says("One paragraph unchanged");
    expect(app.texts().join("|")).toContain("25");
    await app.press("id:wording-changes");
    await app.waitFor("id:wording-text");
    await app.press("id:wording-back");
    await app.waitUntil(() => all.length === 4);
    expect(all.at(-1)!.body).toBe("It costs $25.\n\nCall Bo.");
  });
}

test("the words before are deleted: it says so and changes nothing", async () => {
  const { app, all, says } = await start([[ADA, "It costs $20."], [TEUMI, "It costs $25."]]);
  Object.assign(all[0], { title: "", body: "", deleted: { by: BO, at_ms: Date.now() } });
  await app.press("id:last-change-undo");
  await says("The wording before this is deleted, so there is nothing to go back to.");
  await app.press("id:last-change-open");
  await says("The wording before it is deleted, so what changed can't be shown.");
  expect(all.length).toBe(2);
});

test("See what changed shows the change at once, in the words the page shows", async () => {
  const { app, says } = await start([[ADA, "It costs $20."], [TEUMI, "It costs $20.\n\n## From the files\n\n**notes.txt** says:\n\n- Call Bo.\n- Pay 2 * 3 dollars."]]);
  await app.press("id:last-change-open");
  await app.waitFor("id:changes");
  await says("One paragraph unchanged");
  const words = app.texts().join("|");
  for (const shown of ["From the files", "notes.txt says:", "• Call Bo.", "• Pay 2 * 3 dollars."]) expect(words).toContain(shown);
  for (const mark of ["##", "**", "- Call"]) expect(words.includes(mark)).toBe(false);
  // It is the page as it is now: deleting it isn't offered here.
  expect(app.shows("id:wording-delete")).toBe(false);
  await app.press("id:wording-changes");
  await app.waitFor("id:wording-text");
});

test("when only the look changed, it says so", async () => {
  const { app, says } = await start([[ADA, "Call Bo."], [TEUMI, "## Call Bo."]]);
  await app.press("id:last-change-open");
  await says("Only how it looks changed.");
});
