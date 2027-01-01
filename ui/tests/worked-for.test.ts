// How long a run worked. Jan 1 (live run): a run that goes on after an answer is a run of its own, and
// its end said "Worked for 1s" after two minutes of work, because it counted only the last second.
import { expect, test } from "nsh/test";
import { apply, blocks, empty, type Envelope, footerOf } from "../transcript";

const at = (s: number) => new Date(Date.UTC(2027, 0, 1, 0, 0, s)).toISOString();

test("a run that went on after an answer counts the work before the question too, not the wait", () => {
  const t = empty();
  let seq = 0;
  const env = (run: string, s: number, event: Envelope["event"]) => ({ seq: ++seq, task_id: "tk", run_id: run, ts: at(s), event }) as Envelope;
  apply(t, env("r1", 0, { type: "UserMessage", message_id: "m1", parts: [{ type: "text", text: "Work in this order" }] }));
  apply(t, env("r1", 0, { type: "RunStarted", reason: "prompt" }));
  apply(t, env("r1", 110, { type: "RunFinished", outcome: { type: "interrupt" } }));
  // 70 seconds go by before the person answers.
  apply(t, env("r2", 180, { type: "RunStarted", reason: "resume", parent_run_id: "r1" }));
  apply(t, env("r2", 181, { type: "RunFinished", outcome: { type: "success" } }));
  const runs = t.items.filter((i) => i.kind === "run");
  expect(footerOf(runs.find((r) => r.id === "run:r2")!)).toBe("Worked for 1m 51s");
  expect(blocks(t.items, true).some((b) => b.kind === "item" && b.item.id === "run:r2")).toBe(true);
});

test("twice paused and twice gone on, every part counts", () => {
  const t = empty();
  let seq = 0;
  const env = (run: string, s: number, event: Envelope["event"]) => ({ seq: ++seq, task_id: "tk", run_id: run, ts: at(s), event }) as Envelope;
  apply(t, env("r1", 0, { type: "RunStarted", reason: "prompt" }));
  apply(t, env("r1", 20, { type: "RunFinished", outcome: { type: "interrupt" } }));
  apply(t, env("r2", 30, { type: "RunStarted", reason: "resume", parent_run_id: "r1" }));
  apply(t, env("r2", 40, { type: "RunFinished", outcome: { type: "interrupt" } }));
  apply(t, env("r3", 50, { type: "RunStarted", reason: "resume", parent_run_id: "r2" }));
  apply(t, env("r3", 55, { type: "RunFinished", outcome: { type: "success" } }));
  expect(footerOf(t.items.find((r) => r.id === "run:r3")!)).toBe("Worked for 35s");
});

test("a run with no run before it counts as it always did", () => {
  const t = empty();
  let seq = 0;
  const env = (s: number, event: Envelope["event"]) => ({ seq: ++seq, task_id: "tk", run_id: "r1", ts: at(s), event }) as Envelope;
  apply(t, env(0, { type: "RunStarted", reason: "prompt" }));
  apply(t, env(12, { type: "RunFinished", outcome: { type: "success" } }));
  expect(footerOf(t.items.find((r) => r.id === "run:r1")!)).toBe("Worked for 12s");
});
