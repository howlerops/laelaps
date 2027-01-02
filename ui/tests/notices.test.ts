// What the Mac app says while its window is behind others (ui/notices.ts, APPS-005).
import { expect, test } from "nsh/test";
import type { ThreadRow } from "../hub";
import { news } from "../notices";
import type { Status } from "../status";

const row = (thread_id: string, status: string, more: Partial<ThreadRow> = {}): ThreadRow => ({ thread_id, status, machine_id: "m", ...more });
const waiting = { pending_interrupts: [{ interrupt_id: "i", kind: "permission", options: [] }] };
const seen = (now: ThreadRow[], before: [string, Status][] | null) => news(before && new Map(before), now).map((n) => [n.id, n.status]);

test("a task that begins to wait, ends or fails is news, once", () => {
  expect(seen([row("a", "running", waiting)], [["a", "working"]])).toEqual([["a", "needs_you"]]);
  expect(seen([row("a", "running", waiting)], [["a", "needs_you"]])).toEqual([]);
  expect(seen([row("a", "done")], [["a", "working"]])).toEqual([["a", "done"]]);
  expect(seen([row("a", "failed")], [["a", "needs_you"]])).toEqual([["a", "failed"]]);
  expect(seen([row("a", "running")], [["a", "needs_you"]])).toEqual([]);
});

test("nothing is said of what was there already, of old tasks, or of somebody else's", () => {
  expect(seen([row("a", "running", waiting)], null)).toEqual([]);
  expect(seen([row("old", "done")], [])).toEqual([]);
  expect(seen([row("new", "running", waiting)], [])).toEqual([["new", "needs_you"]]);
  expect(seen([row("b", "running", { ...waiting, person: "Bo" })], [["b", "working"]])).toEqual([]);
});
