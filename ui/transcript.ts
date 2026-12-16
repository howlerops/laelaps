// The thread's transcript from its event log (docs/specs/turn-event.md §4), as web/src/transcript.js
// keeps it: one item per message, tool call, interrupt, run, subagent and step, updated in place
// as their later events arrive. Events at or below the last applied seq are dropped, so a replay
// after a reconnect changes nothing.

export type Envelope = {
  seq: number;
  ts?: string;
  run_id?: string;
  task_id?: string;
  event: { type: string; [key: string]: unknown };
};

export type Item = {
  id: string;
  kind: string;
  key: string;
  seq: number;
  text?: string;
  role?: string;
  open?: boolean;
  title?: string;
  status?: string;
  interruptKind?: string;
  options?: { option_id: string; name: string; kind?: string }[];
  outcome?: { type?: string; option_id?: string } | null;
  resolvedBy?: unknown;
  message?: string;
  name?: string;
  /** A user message's file names. */
  files?: string[];
};

export type Transcript = {
  lastSeq: number;
  items: Item[];
  states: Record<string, unknown>;
  /** The task that is running (Stop cancels it), as web/src/composer.js's TaskTracker keeps it. */
  task: string | null;
};

export const empty = (): Transcript => ({ lastSeq: 0, items: [], states: {}, task: null });

/** A task waiting behind the running one (`thread.pending_tasks`, turn-event.md §5). */
export type PendingTask = { task_id: string; preview?: string };

export function pendingTasks(t: Transcript): PendingTask[] {
  const thread = t.states.thread as { pending_tasks?: unknown } | undefined;
  const list = thread?.pending_tasks;
  return Array.isArray(list) ? (list as PendingTask[]).filter((task) => task && typeof task.task_id === "string") : [];
}

function track(t: Transcript, env: Envelope): void {
  const task = env.task_id;
  if (!task) return;
  const type = env.event.type;
  if (type === "UserMessage" || type === "RunStarted") t.task = task;
  else if (t.task === task) {
    const paused = type === "RunFinished" && (env.event.outcome as E | undefined)?.type === "interrupt";
    if ((type === "RunFinished" && !paused) || type === "RunError") t.task = null;
  }
}

type E = Record<string, unknown>;
const clone = <T,>(v: T): T => (v === undefined ? v : (JSON.parse(JSON.stringify(v)) as T));
const str = (v: unknown): string | undefined => (typeof v === "string" ? v : undefined);

const textOf = (parts: unknown): string =>
  Array.isArray(parts)
    ? parts
        .filter((p) => p && typeof p === "object" && (p as E).type === "text")
        .map((p) => String((p as E).text ?? ""))
        .join("\n")
    : "";

const filesOf = (parts: unknown): string[] =>
  Array.isArray(parts)
    ? parts
        .filter((p) => p && typeof p === "object" && (p as E).type === "file")
        .map((p) => String((p as E).name ?? "file"))
    : [];

function upsert(t: Transcript, kind: string, key: string, env: Envelope, fields: Partial<Item>): Item {
  const id = `${kind}:${key}`;
  let at = t.items.findIndex((item) => item.id === id);
  if (at < 0) {
    t.items = [...t.items, { id, kind, key, seq: env.seq }];
    at = t.items.length - 1;
  }
  const next = { ...t.items[at], ...fields };
  t.items = t.items.map((item, i) => (i === at ? next : item));
  return next;
}

/** A JSON Patch (RFC 6902) subset: add, replace, remove. Enough for the thread's states. */
export function applyPatch(doc: unknown, patch: unknown): unknown {
  if (!Array.isArray(patch)) return doc;
  let root = clone(doc ?? {}) as E;
  for (const op of patch as E[]) {
    const path = String(op.path ?? "")
      .split("/")
      .slice(1)
      .map((p) => p.replace(/~1/g, "/").replace(/~0/g, "~"));
    if (path.length === 0) {
      if (op.op === "add" || op.op === "replace") root = clone(op.value) as E;
      continue;
    }
    let parent: E | unknown[] = root;
    for (const part of path.slice(0, -1)) {
      const next: unknown = (parent as E)[part];
      if (next === undefined || next === null || typeof next !== "object") {
        (parent as E)[part] = {};
      }
      parent = (parent as E)[part] as E;
    }
    const last = path[path.length - 1];
    if (Array.isArray(parent)) {
      const index = last === "-" ? parent.length : Number(last);
      if (op.op === "add") parent.splice(index, 0, clone(op.value));
      else if (op.op === "replace") parent[index] = clone(op.value);
      else if (op.op === "remove") parent.splice(index, 1);
    } else if (op.op === "add" || op.op === "replace") {
      (parent as E)[last] = clone(op.value);
    } else if (op.op === "remove") {
      delete (parent as E)[last];
    }
  }
  return root;
}

function message(t: Transcript, kind: string, e: E, env: Envelope, phase: "start" | "content" | "end") {
  const key = str(e.message_id) ?? `seq${env.seq}`;
  if (phase === "start") upsert(t, kind, key, env, { role: str(e.role) ?? kind, text: "", open: true });
  else if (phase === "content") {
    const at = t.items.find((item) => item.id === `${kind}:${key}`);
    upsert(t, kind, key, env, { text: (at?.text ?? "") + (str(e.delta) ?? ""), open: at?.open ?? true });
  } else upsert(t, kind, key, env, { open: false });
}

/** Applies one envelope. Returns false when it was already applied (seq at or below the last). */
export function apply(t: Transcript, env: Envelope): boolean {
  if (typeof env.seq !== "number" || env.seq <= t.lastSeq) return false;
  t.lastSeq = env.seq;
  track(t, env);
  const e = env.event as E;
  const run = env.run_id ?? `seq${env.seq}`;
  switch (env.event.type) {
    case "UserMessage":
      upsert(t, "user", str(e.message_id) ?? `seq${env.seq}`, env, { text: textOf(e.parts), files: filesOf(e.parts) });
      break;
    case "TextMessageStart":
      message(t, "text", e, env, "start");
      break;
    case "TextMessageContent":
      message(t, "text", e, env, "content");
      break;
    case "TextMessageEnd":
      message(t, "text", e, env, "end");
      break;
    case "ReasoningMessageStart":
      message(t, "reasoning", e, env, "start");
      break;
    case "ReasoningMessageContent":
      message(t, "reasoning", e, env, "content");
      break;
    case "ReasoningMessageEnd":
      message(t, "reasoning", e, env, "end");
      break;
    case "ToolCallStart":
      upsert(t, "tool", str(e.tool_call_id) ?? `seq${env.seq}`, env, {
        title: str(e.title) ?? str(e.tool_call_id),
        status: str(e.status) ?? "pending",
      });
      break;
    case "ToolCallEnd":
      upsert(t, "tool", str(e.tool_call_id) ?? `seq${env.seq}`, env, { status: str(e.status) ?? "completed" });
      break;
    case "Interrupt":
      upsert(t, "interrupt", str(e.interrupt_id) ?? `seq${env.seq}`, env, {
        title: str(e.title),
        interruptKind: str(e.kind),
        options: Array.isArray(e.options) ? (e.options as Item["options"]) : [],
        outcome: null,
      });
      break;
    case "InterruptResolved":
      upsert(t, "interrupt", str(e.interrupt_id) ?? `seq${env.seq}`, env, {
        outcome: (e.outcome as Item["outcome"]) ?? { type: "resolved" },
        resolvedBy: e.resolved_by ?? null,
      });
      break;
    case "RunStarted":
      upsert(t, "run", run, env, { status: "running" });
      break;
    case "RunFinished": {
      const outcome = e.outcome as E | undefined;
      upsert(t, "run", run, env, { status: outcome?.type === "interrupt" ? "interrupted" : "finished" });
      break;
    }
    case "RunError":
      upsert(t, "run", run, env, { status: "error", message: str(e.message) ?? str(e.code) });
      break;
    case "SubagentStarted":
      upsert(t, "subagent", str(e.subagent_run_id) ?? `seq${env.seq}`, env, { name: str(e.name), status: "running" });
      break;
    case "SubagentFinished":
      upsert(t, "subagent", str(e.subagent_run_id) ?? `seq${env.seq}`, env, { status: "finished" });
      break;
    case "SubagentError":
      upsert(t, "subagent", str(e.subagent_run_id) ?? `seq${env.seq}`, env, { status: "error" });
      break;
    case "StateSnapshot":
      t.states = { ...t.states, [String(e.scope)]: clone(e.snapshot) };
      break;
    case "StateDelta":
      t.states = { ...t.states, [String(e.scope)]: applyPatch(t.states[String(e.scope)], e.patch) };
      break;
    default:
      break;
  }
  return true;
}

/** The line a person reads for an item, or null for items the screen leaves out. */
export function lineOf(item: Item): string | null {
  switch (item.kind) {
    case "user":
      return `You: ${[item.text ?? "", item.files?.length ? `[${item.files.join(", ")}]` : ""].filter(Boolean).join(" ")}`;
    case "text":
      return `Agent: ${item.text ?? ""}`;
    case "reasoning":
      return `Thinking: ${item.text ?? ""}`;
    case "tool":
      return `Tool ${item.title ?? item.key}: ${item.status ?? ""}`;
    case "interrupt":
      if (!item.outcome) return `${item.title ?? "Approval"}: needs you`;
      {
        const chosen = item.options?.find((o) => o.option_id === item.outcome?.option_id);
        return chosen ? `${item.title ?? "Approval"}: ${chosen.name}` : `${item.title ?? "Approval"}: resolved`;
      }
    case "run":
      if (item.status === "running") return "Run: running";
      if (item.status === "interrupted") return "Run paused: waiting for you";
      if (item.status === "error") return `Run failed: ${item.message ?? "error"}`;
      return "Run: finished";
    case "subagent":
      return `Subagent ${item.name ?? item.key}: ${item.status ?? ""}`;
    default:
      return null;
  }
}
