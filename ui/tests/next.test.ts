// What an idea offers next (ui/next.ts, IDEA-042), from what is on its page.
import { expect, test } from "nsh/test";
import { type Held, nextOf, pressOf, SHORT } from "../next";

const held = (now: Partial<Held>): Held => ({ body: "", talks: [], thoughts: 0, sketches: 0, detours: 0, ...now });
const ids = (now: Partial<Held>) => nextOf(held(now)).steps.map((s) => s.id);

test("an empty page is drafted, or asked about", () => {
  expect(ids({})).toEqual(["draft-page", "interview-me"]);
  expect(nextOf(held({})).steps[0]!.hand).toEqual({ say: "Draft the page for me", start: true });
});

test("a line or two is a start: questions lead, a sketch and the rest of the page stand behind", () => {
  expect(ids({ body: "Sample web pages turn into full apps" })).toEqual(["interview-me", "show-me", "draft-page"]);
  expect(nextOf(held({ body: "x" })).steps[2]!.hand).toEqual({ say: "Write the rest for me", draft: "page" });
});

test("a page that says enough is shown first", () => {
  expect(ids({ body: "a".repeat(SHORT) })).toEqual(["show-me", "interview-me", "draft-detours"]);
  expect(ids({ body: "a".repeat(SHORT), detours: 1 })).toEqual(["show-me", "interview-me"]);
});

test("once there is a sketch, what is still open comes next", () => {
  expect(ids({ body: "a", sketches: 1 })).toEqual(["interview-me", "draft-detours"]);
});

test("notes that nobody went through come before anything", () => {
  const talks = [{ id: "tk_2", title: "Tuesday" }, { id: "tk_1", title: "Monday" }];
  expect(nextOf(held({ talks })).steps[0]!.hand).toEqual({ split: "tk_2" });
  expect(nextOf(held({ talks, body: "a" })).says).toContain("Tuesday");
  expect(ids({ talks, thoughts: 2, body: "a" })[0]).toBe("interview-me");
});

test("never more than three", () => {
  for (const body of ["", "a", "a".repeat(SHORT)]) for (const sketches of [0, 1]) expect(ids({ body, sketches }).length).toBeLessThan(4);
});

test("a press is known by its words, so that it can be asked again whole", () => {
  expect(pressOf("Draft the page for me")).toEqual({ say: "Draft the page for me", start: true });
  expect(pressOf("Suggest side thoughts")).toEqual({ say: "Suggest side thoughts", draft: "detours" });
  expect(pressOf("Who is it for?")).toBe(null);
});
