// M7-018: the task's current step, worked out from what the page knows, in a fixed order, with a
// limit for each step past which the page says what is wrong.
import { expect, test } from "nsh/test";
import { currentStep, lasted, type StepInput } from "../progress";
import { apply, empty, type Envelope, type Item } from "../transcript";

const T0 = Date.parse("2026-12-25T22:00:00Z");
const iso = (s: number) => new Date(T0 + s * 1000).toISOString();
const base = (over: Partial<StepInput> = {}): StepInput => ({ now: T0 + 5000, unsent: [], transcript: empty(), inCloud: true, runState: "running", online: true, agent: "Teumi", ...over });

/** A follow-up (task tk_2) after a finished first task, as the hub sends it. */
function followUp(more: Envelope[] = []) {
  const t = empty();
  const env = (seq: number, task: string, at: number, event: Envelope["event"]): Envelope => ({ seq, task_id: task, run_id: `r_${task}`, ts: iso(at), event });
  for (const e of [
    env(1, "tk_1", -100, { type: "UserMessage", message_id: "m1", parts: [{ type: "text", text: "first" }] }),
    env(2, "tk_1", -99, { type: "RunStarted" }),
    env(3, "tk_1", -90, { type: "RunFinished", outcome: { type: "success" } }),
    env(4, "tk_2", 0, { type: "UserMessage", message_id: "m2", parts: [{ type: "text", text: "Make sure README.md has one new line" }] }),
    ...more,
  ])
    apply(t, e);
  return t;
}

test("an unsent message is the first step, and late past 20 s with Send again", () => {
  expect(currentStep(base({ unsent: [{ at: T0, failed: false }] }))?.key).toBe("sending");
  const late = currentStep(base({ now: T0 + 21_000, unsent: [{ at: T0, failed: false }] }));
  expect(late?.late).toBe(true);
  expect(late?.retry).toBe("send");
});

test("a follow-up to a sleeping task names the wake, not Done, and is late after a minute", () => {
  const t = followUp();
  const asleep = currentStep(base({ transcript: t, runState: "stopped", online: false }));
  expect(asleep?.text).toBe("Waking this task's copy");
  expect(asleep?.late).toBe(false);
  const late = currentStep(base({ now: T0 + 61_000, transcript: t, runState: "stopped", online: false }));
  expect(late?.late).toBe(true);
  expect(late?.retry).toBe("wake");
  // Woken again: it has the usual time from then, and the button comes back only after it.
  const again = (now: number) => currentStep(base({ now, transcript: t, runState: "stopped", online: false, wokenAt: T0 + 60_000 }));
  expect(again(T0 + 61_000)?.late).toBe(false);
  expect(again(T0 + 121_000)?.late).toBe(true);
});

test("then connecting, then starting the agent", () => {
  const t = followUp();
  // A copy that sleeps is "running" too, with its computer away: that is a wake, with a wake's time.
  const wakes = (now: number) => currentStep(base({ now, transcript: t, online: false }));
  expect(wakes(T0 + 40_000)).toMatchObject({ key: "waking", late: false });
  expect(wakes(T0 + 61_000)).toMatchObject({ key: "waking", late: true, retry: "wake" });
  expect(currentStep(base({ transcript: t, online: false, inCloud: false }))?.key).toBe("connecting");
  expect(currentStep(base({ transcript: t }))?.text).toBe("Starting Teumi");
  // Late, it says what is most often wrong, and offers the page the sign-in is on.
  const late = currentStep(base({ now: T0 + 91_000, transcript: t }));
  expect(late).toMatchObject({ late: true, retry: "stop", signin: true });
  expect(late?.lateText).toContain("Its sign-in may be missing or over.");
  const own = currentStep(base({ now: T0 + 91_000, transcript: t, inCloud: false }));
  expect(own).toMatchObject({ late: true, retry: "stop", signin: false });
});

test("a copy that is gone is late from the start, and offers Stop", () => {
  const step = currentStep(base({ transcript: followUp(), gone: true, online: false, runState: undefined }));
  expect(step).toMatchObject({ text: "Its copy is gone", since: T0, late: true, retry: "stop" });
  expect(step?.lateText).toContain("start the task again");
  // One that is only quiet isn't said to be up.
  expect(currentStep(base({ now: T0 + 31_000, transcript: followUp(), online: false }))?.lateText).toBe("Its copy hasn't woken up yet.");
});

test("a running step is named, quiet for 5 minutes is late, and a question waits with no limit", () => {
  const tool: Envelope = { seq: 6, task_id: "tk_2", run_id: "r_tk_2", ts: iso(30), event: { type: "ToolCallStart", tool_call_id: "c1", title: "git status" } };
  const t = followUp([{ seq: 5, task_id: "tk_2", run_id: "r_tk_2", ts: iso(20), event: { type: "RunStarted" } }, tool]);
  expect(currentStep(base({ now: T0 + 40_000, transcript: t }))?.key).toBe("running");
  expect(currentStep(base({ now: T0 + 400_000, transcript: t }))?.late).toBe(true);
  const asked: Item = { id: "interrupt:i", kind: "interrupt", key: "i", seq: 7, taskId: "tk_2", at: iso(35) };
  const waiting = currentStep(base({ now: T0 + 4_000_000, transcript: { ...t, items: [...t.items, asked] } }));
  expect(waiting?.key).toBe("waiting");
  expect(waiting?.late).toBe(false);
});

test("a task with no open run has no step", () => {
  const t = followUp([
    { seq: 5, task_id: "tk_2", run_id: "r_tk_2", ts: iso(20), event: { type: "RunStarted" } },
    { seq: 6, task_id: "tk_2", run_id: "r_tk_2", ts: iso(25), event: { type: "RunFinished", outcome: { type: "success" } } },
  ]);
  expect(currentStep(base({ transcript: t }))).toBe(null);
  expect(lasted(5_000)).toBe("5 s");
  expect(lasted(125_000)).toBe("2 min");
});
