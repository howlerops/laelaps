// The agent stopped itself and waits for the person's word (`stop_reason: needs_person`): the run's
// end says so, and the task's row counts as waiting without a question to answer.
import { expect, test } from "nsh/test";
import { statusLine, threadStatus } from "../status";
import type { ThreadRow } from "../hub";
import { apply, blocks, empty, type Envelope, footerOf } from "../transcript";

const run = (...reasons: string[]) => {
  const t = empty();
  let seq = 0;
  for (const [n, stop_reason] of reasons.entries()) {
    const env = (event: Envelope["event"]) => ({ seq: ++seq, task_id: `t${n}`, run_id: `r${n}`, ts: new Date(seq * 1000).toISOString(), event }) as Envelope;
    apply(t, env({ type: "UserMessage", message_id: `m${n}`, parts: [{ type: "text", text: "Fix the test" }] }));
    apply(t, env({ type: "RunStarted" }));
    apply(t, env({ type: "RunFinished", outcome: { type: "success", stop_reason } }));
  }
  return blocks(t.items, true).flatMap((b) => (b.kind === "item" && b.item.kind === "run" ? [footerOf(b.item)] : []));
};

test("a run that ends for the person's word says that it waits, and the next one ends as always", () => {
  expect(run("needs_person", "end_turn")).toEqual(["Paused · waiting for you", "Worked for 1s"]);
});

test("its row waits for you, with nothing to approve", () => {
  const row = { status: "needs_you", pending_interrupts: [] } as unknown as ThreadRow;
  expect(threadStatus(row)).toBe("needs_you");
  expect(statusLine(row)).toBe("Waiting for you");
});
