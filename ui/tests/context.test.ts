// Shared context's words and shapes (ui/context.ts, client-api.md §5.20).
import { expect, test } from "nsh/test";
import { type Entry, entryLine, type Home, homeLine, stillTrue, withoutSuggestions, wordsFrom, wordsProblem } from "../context";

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
  home: "saved",
  home_error: null,
  theirs: null,
  ...extra,
});
const home = (extra: Partial<Home> = {}): Home => ({
  available: true,
  state: "ok",
  person: "Ada",
  expires_at_ms: NOW + 80 * DAY,
  workspace: { slug: "lab", name: "Lab" },
  waiting: 0,
  conflicts: 0,
  refused: 0,
  retrying: false,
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
  expect(entryLine(entry(), true, NOW)).toBe("Ada · Dec 24");
  expect(entryLine(entry({ updated_at_ms: NOW - 400 * DAY }), true, NOW)).toBe("Ada · Nov 19, 2025");
  expect(entryLine(entry({ home: "waiting" }), true, NOW)).toBe("Ada · Dec 24 · on its way to knowledge-ops");
  // Not connected: nothing is on its way anywhere.
  expect(entryLine(entry({ home: "waiting" }), false, NOW)).toBe("Ada · Dec 24");
  expect(entryLine(entry({ home: "refused" }), true, NOW)).toBe("Ada · Dec 24 · not in knowledge-ops");
  expect(entryLine(entry({ state: "replaced" }), true, NOW)).toBe("Ada · Dec 24 · replaced");
});

test("only a plan nobody touched for a month is asked about", () => {
  expect(stillTrue(entry({ kind: "plan", updated_at_ms: NOW - 31 * DAY }), NOW)).toBe(true);
  expect(stillTrue(entry({ kind: "plan", updated_at_ms: NOW - 29 * DAY }), NOW)).toBe(false);
  expect(stillTrue(entry({ updated_at_ms: NOW - 90 * DAY }), NOW)).toBe(false);
});

test("the connection says when it needs a new token, before and after it runs out", () => {
  expect(homeLine(home(), NOW)).toEqual({ text: "Everything is saved in Lab in knowledge-ops, as Ada.", ask: false });
  expect(homeLine(home({ expires_at_ms: NOW + 10 * DAY }), NOW)).toEqual({ text: "Your knowledge-ops token runs out by Jan 3, 2027. Connect a new one before then.", ask: true });
  expect(homeLine(home({ expires_at_ms: NOW - DAY }), NOW).ask).toBe(true);
  expect(homeLine(home({ state: "refused", waiting: 2 }), NOW)).toEqual({ text: "knowledge-ops no longer takes your token. Connect a new one; 2 entries wait here until then.", ask: true });
  expect(homeLine(home({ state: "none", person: null, expires_at_ms: null }), NOW).ask).toBe(true);
  expect(homeLine(home({ waiting: 1, retrying: true }), NOW).text).toBe("Connected to Lab in knowledge-ops. 1 entry waits to be sent; it has not answered yet.");
  expect(homeLine(home({ available: false, state: "none" }), NOW).ask).toBe(false);
});
