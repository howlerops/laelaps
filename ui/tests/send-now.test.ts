// A message the agent takes in the middle of its work (piece 34) stands where it was read, and the turn
// it reached goes on around it.
import { expect, test } from "nsh/test";
import { apply, blocks, currentPlan, currentStep, empty, type Envelope, pendingTasks } from "../transcript";

let seq = 0;
const env = (task: string | null, event: Envelope["event"]): Envelope => ({ seq: ++seq, task_id: task, run_id: task ? `r_${task}` : null, ts: new Date(seq * 1000).toISOString(), event }) as Envelope;
const text = (words: string) => [{ type: "text", text: words }];
const said = (task: string, words: string) => env(task, { type: "UserMessage", message_id: `m_${task}`, parts: text(words) });
const taken = (task: string, into: string, words: string) =>
  env(null, { type: "Custom", name: "steer_delivered", value: { task_id: into, message_id: `m_${task}`, parts: text(words), author: { kind: "user", id: "u" } } });
const waits = (entries: Record<string, unknown>[]) => env(null, { type: "StateSnapshot", scope: "thread", snapshot: { pending_tasks: entries } });
const step = (id: string, status: string, content?: unknown) => env("t1", { type: "ToolCallStart", tool_call_id: id, title: id, kind: "execute", status, ...(content ? { content } : {}) });
const plan = (...entries: [string, string][]) =>
  env("t1", { type: "Activity", activity_id: "plan", activity_type: "plan", mode: "snapshot", content: { entries: entries.map(([content, status]) => ({ content, status })) } });

test("it stands between the steps, and neither the plan nor the step going on stops for it", () => {
  const t = empty();
  for (const e of [said("t1", "go"), env("t1", { type: "RunStarted" }), plan(["a", "in_progress"], ["b", "pending"]), step("c1", "completed"), step("c2", "in_progress"), waits([{ task_id: "t2", sending: true }])]) apply(t, e);
  expect(pendingTasks(t)).toEqual([{ task_id: "t2", sending: true }]);
  for (const e of [taken("t2", "t1", "use tabs"), waits([])]) apply(t, e);
  expect(pendingTasks(t)).toEqual([]);
  expect(t.task).toBe("t1");
  expect(currentPlan(t.items)?.length).toBe(2);
  expect(currentStep(t.items)?.key).toBe("c2");
  const note = t.items.find((item) => item.id === "user:m_t2")!;
  expect([note.text, note.during, note.taskId]).toEqual(["use tabs", true, "t1"]);
  apply(t, step("c3", "completed"));
  apply(t, env("t1", { type: "RunFinished", outcome: { type: "success" } }));
  // One plan, after the turn's end: the note did not cut the turn in two.
  expect(blocks(t.items, false).map((b) => b.kind)).toEqual(["item", "steps", "item", "steps", "item", "plan"]);
});

test("the same word twice is one message", () => {
  const t = empty();
  apply(t, said("t1", "go"));
  apply(t, taken("t2", "t1", "use tabs"));
  apply(t, taken("t2", "t1", ""));
  expect(t.items.filter((item) => item.kind === "user").map((item) => item.text)).toEqual(["go", "use tabs"]);
});
