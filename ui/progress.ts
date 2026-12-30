// M7-018: the step a task is on, worked out in a fixed order from what the page already knows,
// so its page always names what is going on, for every message and not only the first. Each
// step has a time limit; past it the line says what is wrong and offers what to do.
//
// The order: an unsent message (the outbox), then a message the hub took whose run has not
// started (the task's copy waking, its runner connecting, the agent starting), then the run
// (waiting for an answer, a step running, thinking). A task with no open run has no step: the
// page's bottom line says Done, Failed or Stopped.

import type { Item, Transcript } from "./transcript";

export type StepKey = "sending" | "waking" | "connecting" | "starting" | "waiting" | "running" | "thinking";

/** What pressing the late line's button does. */
export type Retry = "send" | "wake" | "stop";

export type Step = {
  key: StepKey;
  text: string;
  /** When the step began (ms since the epoch). */
  since: number;
  /** How long it may take before the line says it is late; null for none. */
  limitMs: number | null;
  /** Past the limit. */
  late: boolean;
  /** What the line says when late. */
  lateText?: string;
  retry?: Retry;
  /** Past the limit, its sign-in is worth a look: the line offers the page it is on. */
  signin?: boolean;
};

export const LIMITS: Record<StepKey, number | null> = {
  sending: 20_000,
  waking: 60_000,
  connecting: 30_000,
  starting: 90_000,
  waiting: null,
  // No word from the agent: measured from its last event, not the step's start.
  running: 300_000,
  thinking: 300_000,
};

export type StepInput = {
  now: number;
  /** This thread's outbox entries not yet taken by the hub: when each was queued. */
  unsent: { at: number; failed: boolean }[];
  transcript: Transcript;
  /** Cloud work: its copy can be asleep. */
  inCloud: boolean;
  /** The workspace's run_state, for cloud work. */
  runState?: string | null;
  /** When "Wake it again" was last pressed and taken, for cloud work: it has the usual time from then. */
  wokenAt?: number;
  /** Its cloud copy was archived: nothing can run there any more. */
  gone?: boolean;
  /** The runner's computer is online. */
  online: boolean;
  agent: string;
};

const time = (iso: string | undefined, fallback: number): number => {
  const at = iso ? Date.parse(iso) : Number.NaN;
  return Number.isFinite(at) ? at : fallback;
};

function step(input: StepInput, key: StepKey, text: string, since: number, extra: Partial<Step> = {}, measured = since): Step {
  const limitMs = LIMITS[key];
  return { key, text, since, limitMs, late: limitMs !== null && input.now - measured > limitMs, ...extra };
}

const ACTIVE = (item: Item) => item.status !== "completed" && item.status !== "failed";

/** The step the task is on now, or null when no run is open. */
export function currentStep(input: StepInput): Step | null {
  const pending = input.unsent.filter((entry) => !entry.failed);
  if (pending.length > 0) {
    const since = Math.min(...pending.map((entry) => entry.at));
    return step(input, "sending", "Sending your message", since, {
      lateText: "Your message hasn't reached Laelaps yet. Check your connection.",
      retry: "send",
    });
  }
  const t = input.transcript;
  const task = t.task;
  if (!task) return null;
  // Late from the start: no wait helps.
  if (input.gone)
    return step(input, "connecting", "Its copy is gone", time(t.items.filter((item) => item.kind === "user").at(-1)?.at, input.now), {
      late: true,
      lateText: "It was removed, so this can't go on there. Stop it, then start the task again in a new copy.",
      retry: "stop",
    });
  const agent = input.agent || "the agent";
  const items = t.items.filter((item) => item.taskId === task);
  const asked = items.find((item) => item.kind === "user");
  const run = items.filter((item) => item.kind === "run").at(-1);
  const lastAt = time(t.lastAt, input.now);
  if (!run) {
    const since = Math.max(time(asked?.at, lastAt), input.wokenAt ?? 0);
    // A copy that sleeps has the run state `running` too: it is its computer that is away.
    if (input.inCloud && (!input.online || (input.runState && input.runState !== "running")))
      return step(input, "waking", "Waking this task's copy", since, {
        lateText: "Its copy hasn't woken up yet.",
        retry: "wake",
      });
    if (!input.online)
      return step(input, "connecting", "Connecting to it", since, {
        lateText: "Its computer isn't connected.",
      });
    return step(input, "starting", `Starting ${agent}`, since, {
      lateText: `${agent[0]!.toUpperCase()}${agent.slice(1)} hasn't started yet. ${input.inCloud ? "Its sign-in may be missing or over. Stop the task, check the sign-in, then send your message again." : "Check on that computer that it is signed in, or stop the task and send your message again."}`,
      retry: "stop",
      signin: input.inCloud,
    });
  }
  if (run.status !== "running") return null;
  const question = items.find((item) => item.kind === "interrupt" && !item.outcome);
  if (question) return step(input, "waiting", "Waiting for you", time(question.at, lastAt));
  const quiet = {
    lateText: `No word from ${agent} for ${Math.max(1, Math.round((input.now - lastAt) / 60_000))} minutes.`,
    retry: "stop" as Retry,
  };
  const tool = items.filter((item) => item.kind === "tool" && ACTIVE(item)).at(-1);
  if (tool) return step(input, "running", `Running ${tool.title ?? "a step"}`, time(tool.at, lastAt), quiet, lastAt);
  const last = items.at(-1);
  return step(input, "thinking", "Thinking", time(last?.at ?? run.startedAt, lastAt), quiet, lastAt);
}

/** "12 s", "3 min": how long a step has been going. */
export function lasted(ms: number): string {
  const s = Math.max(0, Math.floor(ms / 1000));
  if (s < 60) return `${s} s`;
  const m = Math.floor(s / 60);
  return m < 60 ? `${m} min` : `${Math.floor(m / 60)} h ${m % 60} min`;
}
