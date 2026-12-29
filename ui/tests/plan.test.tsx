// TASK-001: the agent's plan is a live checklist on its task, and a step keeps what an update of it
// does not say.
import { expect, open, test } from "nsh/test";
import { apply, blocks, currentPlan, empty, type Envelope, type Item, planLine, type PlanPoint, planWindow, stepsLine, stepWords } from "../transcript";

let seq = 0;
const env = (task: string, event: Envelope["event"]): Envelope => ({ seq: ++seq, task_id: task, run_id: `r_${task}`, ts: new Date(seq * 1000).toISOString(), event });
const said = (task: string, text: string) => env(task, { type: "UserMessage", message_id: `m_${task}`, parts: [{ type: "text", text }] });
const planned = (task: string, ...entries: [string, string][]) =>
  env(task, { type: "Activity", activity_id: "plan", activity_type: "plan", mode: "snapshot", content: { entries: entries.map(([content, status]) => ({ content, status, priority: "medium" })) } });
const step = (task: string, id: string, fields: Record<string, unknown>) => env(task, { type: "ToolCallStart", tool_call_id: id, ...fields });
const over = (task: string) => env(task, { type: "RunFinished", outcome: { type: "success" } });
const read = (...events: Envelope[]) => {
  const t = empty();
  for (const e of events) apply(t, e);
  return t;
};
const points = (n: number, done: number): PlanPoint[] => Array.from({ length: n }, (_, i) => ({ text: `point ${i}`, status: i < done ? "completed" : i === done ? "in_progress" : "pending" }));

test("each change of the plan replaces it; it stands apart while the run goes on, then after its turn", () => {
  const start = [said("t1", "go"), env("t1", { type: "RunStarted" }), planned("t1", ["Read it", "in_progress"], ["Change it", "pending"])];
  const t = read(...start, step("t1", "c1", { title: "ls", kind: "execute", status: "in_progress" }), planned("t1", ["Read it", "completed"], ["Change it", "in_progress"]), step("t1", "c2", { title: "pwd", kind: "execute" }));
  expect(currentPlan(t.items)?.map((p) => p.status)).toEqual(["completed", "in_progress"]);
  expect(planLine(currentPlan(t.items)!)).toBe("Plan: 1 of 2 done");
  // It does not cut the fold of the steps around it in two.
  expect(blocks(t.items, true).map((b) => b.kind)).toEqual(["item", "steps"]);
  expect(blocks(t.items, false).map((b) => b.kind)).toEqual(["item", "steps", "plan"]);
  // The next turn has no plan until the agent makes or changes one.
  apply(t, over("t1"));
  apply(t, said("t2", "and now"));
  expect(currentPlan(t.items)).toBe(null);
  expect(blocks(t.items, true).map((b) => b.id)).toEqual(["user:m_t1", "steps:tool:c1", "run:r_t1", "plan:m_t1", "user:m_t2"]);
  apply(t, planned("t2", ["Change it", "completed"]));
  expect(planLine(currentPlan(t.items)!)).toBe("Plan: done");
  expect(blocks(t.items, true).filter((b) => b.kind === "plan").length).toBe(1);
  // A plan that was taken back is none.
  apply(t, planned("t2"));
  expect(currentPlan(t.items)).toBe(null);
});

test("a long plan shows the part it is at", () => {
  expect(planWindow(points(8, 3))).toEqual({ before: 0, shown: points(8, 3), after: 0 });
  const middle = planWindow(points(20, 9));
  expect([middle.before, middle.shown.length, middle.after]).toEqual([7, 8, 5]);
  expect(middle.shown[2]?.status).toBe("in_progress");
  expect(planWindow(points(20, 20)).before).toBe(12);
  expect(planWindow(points(20, 0)).before).toBe(0);
});

test("a step keeps its name, kind and paths when an update says only what changed", () => {
  const t = read(
    said("t1", "go"),
    step("t1", "c1", { title: "Write a file", kind: "edit", status: "pending" }),
    step("t1", "c1", { title: "Write src/a.rs", status: "in_progress", locations: [{ path: "src/a.rs" }] }),
    step("t1", "c1", { status: "pending" }),
  );
  const tool = t.items.find((item) => item.kind === "tool")!;
  expect([tool.title, tool.toolKind, tool.paths, tool.status]).toEqual(["Write src/a.rs", "edit", ["src/a.rs"], "pending"]);
  expect(stepWords(tool)).toEqual({ verb: "Changing", what: "src/a.rs" });
  // The same id in a later question is another step.
  apply(t, step("t2", "c1", { status: "in_progress" }));
  expect(t.items.filter((item) => item.kind === "tool").map((item) => item.title)).toEqual(["Write src/a.rs", "c1"]);
});

test("a sketch that is being written is already the step it will be", () => {
  const t = read(step("t1", "c1", { title: "fleet idea_save_sketch", kind: "other", status: "pending" }));
  expect(stepWords(t.items[0]!)).toEqual({ verb: "Building", what: "a sketch" });
  apply(t, step("t1", "c1", { title: 'fleet idea_save_sketch {"title":"Booking"}', status: "in_progress" }));
  expect(stepWords(t.items[0]!)).toEqual({ verb: "Building", what: "a sketch" });
});

test("a helper keeps its name while it tells how far it is", () => {
  const t = read(
    step("t1", "sub1", { title: "subagent: find the tests", kind: "think", status: "in_progress" }),
    step("t1", "sub1", { title: "turn 2 · 900 tok · grep" }),
    step("t1", "sub1", { title: "turn 3 · 1400 tok · read" }),
  );
  expect(stepWords(t.items[0]!)).toEqual({ verb: "Helper", what: "find the tests · turn 3 · 1400 tok · read" });
  // A command may have any words for a title.
  const command: Item = { id: "tool:x", key: "x", kind: "tool", seq: 1, title: "subagent: x", args: { command: "subagent: x" }, toolKind: "execute", status: "completed" };
  expect(stepWords(command).verb).toBe("Ran");
  expect(stepsLine(t.items)).toBe("1 step");
});

test("the checklist on the page: open while it works, then one line that opens", async () => {
  const app = await open("./PlanAlone.tsx", { width: 390, height: 844 });
  await app.waitFor("id:plan");
  expect(app.accessibility("id:plan")?.label).toBe("Plan: 1 of 3 done");
  await app.waitFor("label:Change the page: now");
  await app.press("id:next");
  await app.waitFor("label:Change the page: done");
  await app.press("id:finish");
  await app.waitFor("id:plan", { state: "gone" });
  await app.waitFor("text:Plan: 2 of 3 done");
  expect(app.shows("label:Check it: now")).toBe(false);
  await app.press("id:plan:m1");
  await app.waitFor("label:Check it: now");
});
