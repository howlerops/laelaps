// Shared context's words and shapes (ui/context.ts, client-api.md §5.20).
import { expect, test } from "nsh/test";
import { type Entry, entryLine, stillTrue, withoutSuggestions, wordingLine, wordsFrom, wordsProblem } from "../context";

const DAY = 24 * 60 * 60 * 1000;
const NOW = new Date(2026, 11, 24, 12).getTime();
const entry = (extra: Partial<Entry> = {}): Entry => ({
  id: "ctx_1",
  project: "acme/site",
  kind: "decision",
  state: "kept",
  title: "Prices live in one table",
  body: "",
  by: { id: "u", name: "Ada" },
  agent: null,
  thread_id: null,
  replaces: null,
  replaces_title: null,
  replaced_by: null,
  version: 1,
  created_at_ms: NOW,
  updated_at_ms: NOW,
  earlier: 0,
  ...extra,
});

test("the agent's block of suggestions is not shown, finished or still being written", () => {
  const said = "Done. The footer links to the pricing page.";
  const block = '```laelaps-context\n[{"kind":"decision","title":"One price table"}]\n```';
  expect(withoutSuggestions(`${said}\n\n${block}`)).toBe(said);
  expect(withoutSuggestions(`${said}\n\n${block}\n\nAnything else?`)).toBe(`${said}\n\nAnything else?`);
  expect(withoutSuggestions(`${said}\n\n\`\`\`laelaps-context\n[{"kind":`)).toBe(said);
  // Other code stays.
  expect(withoutSuggestions("Run this:\n\n```sh\nls\n```")).toBe("Run this:\n\n```sh\nls\n```");
});

test("a message becomes a title and its details", () => {
  expect(wordsFrom("## **One price table**\n\nThe page and the invoice read it.")).toEqual({ kind: "decision", title: "One price table", body: "The page and the invoice read it." });
  const long = wordsFrom("a".repeat(300));
  expect([...long.title].length).toBe(200);
  expect(long.body.length).toBe(300);
  expect(wordsProblem(wordsFrom(""))).toBe("Say it in one line first.");
  expect(wordsProblem({ kind: "plan", title: "ok", body: "b".repeat(4001) })).toBe("Keep the details under 4000 characters.");
  expect(wordsProblem({ kind: "plan", title: "ok", body: "" })).toBe("");
});

test("an entry's line says who, when, and where it stands", () => {
  expect(entryLine(entry(), NOW)).toBe("Ada · Dec 24");
  expect(entryLine(entry({ updated_at_ms: NOW - 400 * DAY }), NOW)).toBe("Ada · Nov 19, 2025");
  expect(entryLine(entry({ state: "replaced" }), NOW)).toBe("Ada · Dec 24 · replaced");
});

test("only a plan nobody touched for a month is asked about", () => {
  expect(stillTrue(entry({ kind: "plan", updated_at_ms: NOW - 31 * DAY }), NOW)).toBe(true);
  expect(stillTrue(entry({ kind: "plan", updated_at_ms: NOW - 29 * DAY }), NOW)).toBe(false);
  expect(stillTrue(entry({ updated_at_ms: NOW - 90 * DAY }), NOW)).toBe(false);
});

test("an earlier wording says until when it stood, and who changed it", () => {
  const w = { version: 1, kind: "decision" as const, title: "a", body: "", changed_at_ms: NOW };
  expect(wordingLine({ ...w, changed_by: { id: "u", name: "Ada" } }, NOW)).toBe("Until Dec 24, changed by Ada");
  expect(wordingLine({ ...w, changed_by: null }, NOW)).toBe("Until Dec 24");
});
