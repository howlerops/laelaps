// The thread's transcript from its event log (docs/specs/turn-event.md §4), as web/src/transcript.js
// keeps it: one item per message, tool call, interrupt, run, subagent and step, updated in place
// as their later events arrive. Events at or below the last applied seq are dropped, so a replay
// after a reconnect changes nothing.

import { lineChanges } from "./lines";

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
  /** The task it belongs to, and when it first came (M7-018, for the task's current step). */
  taskId?: string;
  /** A message that reached the agent in the middle of its work. */
  during?: boolean;
  at?: string;
  text?: string;
  role?: string;
  open?: boolean;
  title?: string;
  status?: string;
  interruptKind?: string;
  options?: { option_id: string; name: string; kind?: string }[];
  outcome?: { type?: string; option_id?: string } | null;
  /** Who wrote a message, or answered a question: a person of the org, an agent or a client. */
  by?: Author;
  message?: string;
  name?: string;
  /** A user message's file names. */
  files?: string[];
  /** Why a repo's push failed, when it says (`pr_failed` code: `ci_files`). */
  code?: string;
  /** The agent lost the conversation and got the message again (`message_resent`): how many earlier
   * turns came with it and how many did not, and whether its computer had just started anew. */
  lost?: { turns: number; left: number; restarted: boolean };
  /** A tool call's kind (ACP: read, edit, delete, move, search, execute, think, fetch, other). */
  toolKind?: string;
  /** A tool call's arguments (ToolCallArgs.raw_input): the command of an `execute`, an edit's path. */
  args?: Record<string, unknown>;
  /** The paths a tool call touches. */
  paths?: string[];
  /** A tool call's result text (ToolCallResult). */
  result?: string;
  /** A tool call's diffs (Activity diff), one per path. */
  diffs?: Diff[];
  /** Every file a tool call changed, where its diffs tell only some (ToolCallEnd.files, Teumi 0.1.22):
   * the names, and how many more it changed past the 2,000 named. */
  named?: { files: { path: string; new: boolean }[]; more: number };
  /** A tool call's terminal output (Activity terminal). */
  output?: string;
  /** An interrupt's tool call, and its message. */
  toolCallId?: string;
  /** A tool call's task: the question it belongs to. */
  task?: string;
  /** A run's first and last event times, for "Worked for 85s". */
  startedAt?: string;
  endedAt?: string;
  /** What the runs it went on from (after an answer) worked, in milliseconds, for "Worked for". */
  earlierMs?: number;
  /** A run that the agent ended itself to wait for the person's word (`needs_person`). */
  asks?: boolean;
  /** A plan's points, as the agent last told them (TASK-001). */
  plan?: PlanPoint[];
  /** The point of the plan that was going on when a tool call or a helper began (ui/worksteps.ts). */
  point?: string;
};

export type Author = { id: string; name: string; person: boolean };
const authorOf = (actor: unknown): Author | undefined => {
  const a = actor && typeof actor === "object" ? (actor as Record<string, unknown>) : null;
  return a && typeof a.id === "string" ? { id: a.id, name: typeof a.name === "string" && a.name ? a.name : "Someone", person: a.kind === "user" } : undefined;
};
/** Whether more than the person reading has written or answered here: then each message says who. */
export const severalWrote = (items: Item[], me: string | undefined): boolean => items.some((item) => item.by?.person === true && item.by.id !== me);
/** The name beside a message, or "" where the one reading is the only one who wrote. */
export const byLine = (item: Item, me: string | undefined, several: boolean): string => (!several || !item.by?.person ? "" : item.by.id === me ? "You" : item.by.name);

export type PlanPoint = { text: string; status: "pending" | "in_progress" | "completed" };

export type Diff = { path: string; oldText: string | null; newText: string };

/** One line of a rendered diff: kept, added or removed. */
export type DiffLine = { op: " " | "+" | "-"; text: string };

export type Transcript = {
  /** The conversation beside an idea's page: only there is what the hub adds to a question folded. */
  idea?: boolean;
  lastSeq: number;
  items: Item[];
  states: Record<string, unknown>;
  /** The task that is running (Stop cancels it), as web/src/composer.js's TaskTracker keeps it. */
  task: string | null;
  /** When the newest event came (M7-018). */
  lastAt?: string;
  /** Its computer started anew (`runner_restarted`), and no turn has ended since. */
  restarted?: boolean;
};

export const empty = (idea = false): Transcript => ({ idea, lastSeq: 0, items: [], states: {}, task: null });

/** A task waiting behind the running one (`thread.pending_tasks`, turn-event.md §5). */
export type PendingTask = { task_id: string; preview?: string; /** On its way to the agent that works. */ sending?: boolean; /** It may be sent there now. */ now?: boolean };

export function pendingTasks(t: Transcript): PendingTask[] {
  const thread = t.states.thread as { pending_tasks?: unknown } | undefined;
  const list = thread?.pending_tasks;
  return Array.isArray(list) ? (list as PendingTask[]).filter((task) => task && typeof task.task_id === "string") : [];
}

/** The point of a task's plan that is going on; what comes after the last one is still part of it. */
function pointNow(t: Transcript, task: string | undefined): string | undefined {
  const plan = t.items.find((item) => item.id === `plan:${task ?? "thread"}`)?.plan ?? [];
  return (plan.find((point) => point.status === "in_progress") ?? plan.filter((point) => point.status === "completed").at(-1))?.text;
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

/** What the hub adds after a question about an idea (`crates/hub/src/ideas/ask.rs`, MARK): the page
 * and how to work on it. It shows as one line, the way a file does. Any other note in a task, and what a
 * tool answers, shows word for word. */
const ADDED = /^\[Added by Laelaps: ([^\n]*)\]\n/;
/** Also in the task's own view, where the person never wrote those words. */
const ADDED_PAGE = /^\[Added by Laelaps: the page of ".*", version \d+\]\n/;
const addedOf = (part: unknown, at: number, beside: boolean): string | null => {
  const text = at > 0 && part && typeof part === "object" && (part as E).type === "text" ? (part as E).text : null;
  const found = typeof text === "string" && (beside || ADDED_PAGE.test(text)) ? ADDED.exec(text) : null;
  return found ? found[1]!.charAt(0).toUpperCase() + found[1]!.slice(1) : null;
};

/** `fold`: a question's own words, without what the hub added: any of it `beside` an idea's page, and the
 * page of an idea anywhere. */
type Fold = "beside" | "anywhere";
const textOf = (parts: unknown, fold?: Fold): string =>
  Array.isArray(parts)
    ? parts
        .filter((p, at) => p && typeof p === "object" && (p as E).type === "text" && !(fold && addedOf(p, at, fold === "beside") !== null))
        .map((p) => String((p as E).text ?? ""))
        .join("\n")
    : "";

/** The line for a write the agent's own rules refused, or "" (M7-012e). Teumi refuses AGENTS.md,
 * CLAUDE.md and its .teumi, .claude and .git folders unless the task started with /init or /learn. */
export function blockedWrite(result: string): string {
  const found = /`([^`\n]{1,200})` is write-protected/.exec(result);
  if (!found) return "";
  return `The agent's own rules blocked writing ${found[1]}. Only a task that starts with /init may write AGENTS.md or CLAUDE.md.`;
}

const filesOf = (parts: unknown, fold?: Fold): string[] =>
  Array.isArray(parts)
    ? parts
        .map((p, at) => (p && typeof p === "object" && (p as E).type === "file" ? String((p as E).name ?? "file") : fold ? addedOf(p, at, fold === "beside") : null))
        .filter((name): name is string => name !== null)
    : [];

function upsert(t: Transcript, kind: string, key: string, env: Envelope, fields: Partial<Item>): Item {
  const id = `${kind}:${key}`;
  let at = t.items.findIndex((item) => item.id === id);
  if (at < 0) {
    const point = kind === "tool" || kind === "subagent" ? pointNow(t, env.task_id) : undefined;
    t.items = [...t.items, { id, kind, key, seq: env.seq, ...(env.task_id ? { taskId: env.task_id } : {}), ...(env.ts ? { at: env.ts } : {}), ...(point ? { point } : {}) }];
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
    upsert(t, kind, key, env, { text: joinText(at?.text ?? "", str(e.delta) ?? ""), open: at?.open ?? true });
  } else upsert(t, kind, key, env, { open: false });
}

/** Adds a streamed piece to a message. An agent that sends two of its messages as one stream
 * (Teumi does, Dec 27: "…on the Actions page.Not finished: …") starts the second right after the
 * first's last stop with a capital and no space; a piece of one sentence always brings its own
 * space. Such a start begins a new paragraph. */
export function joinText(before: string, piece: string): string {
  if (/[.!?:]$/.test(before) && /^[A-Z]/.test(piece) && !/\b(?:e\.g|i\.e|etc|vs|Mr|Dr|St)\.$/.test(before)) {
    return `${before}\n\n${piece}`;
  }
  return before + piece;
}

/** Why a repo's work was not pushed or got no pull request, in plain words. */
function prFailedText(repo: string, value: E): string {
  if (str(value.code) === "ci_files") {
    const branch = str(value.branch);
    const saved = branch ? `on its branch ${branch}` : "in its branch";
    return `GitHub didn't let Laelaps change CI files (.github/workflows) in ${repo}, so nothing was pushed. The work is saved in this task's copy ${saved}. You can allow this CI change below, or ask the agent to take the CI file out of its commit.`;
  }
  return `Couldn't push to ${repo} or open its pull request: ${str(value.reason) ?? "unknown error"}`;
}

/** The repo whose work the last run could not push (a `pr_failed` after it), if any: the task is
 * not done, and its page says so (Dec 27: a refused push showed "Done"). */
export function notPushed(t: Transcript): string | undefined {
  const run = t.items.filter((item) => item.kind === "run").at(-1);
  if (!run) return undefined;
  const failed = t.items.find((item) => item.kind === "note" && item.id.startsWith("note:pr:") && item.status === "error" && (item.seq ?? 0) > (run.seq ?? 0));
  return failed ? (failed.key?.split(":")[1] ?? "the repo") : undefined;
}

/** The repo whose push the last run's GitHub refused for a CI file (M1A-017f), if any: the page
 * offers to allow that one change and push again. */
export function ciRefused(t: Transcript): string | undefined {
  const run = t.items.filter((item) => item.kind === "run").at(-1);
  if (!run) return undefined;
  const failed = t.items.find(
    (item) => item.kind === "note" && item.id.startsWith("note:pr:") && item.code === "ci_files" && (item.seq ?? 0) > (run.seq ?? 0),
  );
  return failed ? failed.key?.split(":")[1] : undefined;
}

/** What the page says after a press of Allow this CI change (M1A-017f), from the hub's answer. */
export function ciAllowNote(answer: { needed?: unknown } | null | undefined): string {
  return answer?.needed === false
    ? "This repository already lets agents change CI files. GitHub refused because the Laelaps GitHub App doesn't have the Workflows permission yet: see Settings > Repositories."
    : "Allowed for this repository for an hour. Pushing again…";
}

/** The message that runs the task again so its work is pushed, once a CI change is allowed. */
export const PUSH_AGAIN = "The CI change is allowed now. Don't change anything else: your work will be pushed again.";

/** An agent may number its steps from one again for every question (Teumi does): the step of an earlier
 * question that has this id keeps what it did under a name of its own, and the new one starts clean. */
function retire(t: Transcript, key: string | undefined, task: string | undefined) {
  const old = key && t.items.find((item) => item.id === `tool:${key}`);
  if (!old || old.task === task) return;
  const name = `${key}@${old.task ?? old.seq}`;
  t.items = t.items.map((item) => (item === old ? { ...item, id: `tool:${name}`, key: name } : item));
}

/** The name of a step after an update that has another title for it. Teumi tells how far a helper is
 * in the title of its step ("turn 3 · 1200 tok · bash"): that stands behind the helper's name. */
function renamed(before: string | undefined, title: string): string {
  const helper = before?.startsWith("subagent: ") && /^(?:turn \d+|\d+ turns) · \d+ tok/.test(title);
  return helper ? `${before!.split(" · ")[0]} · ${title}` : title;
}

/** A run that ended: its footer ("Worked for 85s") moves to the end of what the run did. */
function settle(t: Transcript, run: string, env: Envelope, fields: Partial<Item>) {
  const item = upsert(t, "run", run, env, { ...fields, endedAt: env.ts });
  t.items = [...t.items.filter((i) => i.id !== item.id), item];
}

/** An Activity (turn-event.md §4.4): a diff joins its tool call (or stands alone without one), a
 * terminal's output joins the tool call that ran it, a plan is one item per task that each change
 * replaces whole. Policies are left out. */
function activity(t: Transcript, e: E, env: Envelope) {
  const content = (e.content ?? {}) as E;
  const type = str(e.activity_type);
  const mode = str(e.mode);
  if (type === "plan") {
    if (!Array.isArray(content.entries)) return;
    const plan = (content.entries as E[]).flatMap((entry): PlanPoint[] => {
      const text = str(entry?.content)?.trim();
      const status = entry?.status === "completed" || entry?.status === "in_progress" ? entry.status : "pending";
      return text ? [{ text, status }] : [];
    });
    upsert(t, "plan", env.task_id ?? "thread", env, { plan });
  } else if (type === "diff") {
    const path = str(content.path);
    if (!path) return;
    const owner = str(content.tool_call_id);
    const key = owner ?? str(e.activity_id) ?? `seq${env.seq}`;
    const at = t.items.find((item) => item.id === `tool:${key}`);
    const diffs = [...(at?.diffs ?? [])];
    const old = diffs.findIndex((d) => d.path === path);
    const newText = str(content.new_text) ?? "";
    const oldText = content.old_text === null || content.old_text === undefined ? null : (str(content.old_text) ?? "");
    // A long one comes in pieces, both sides of it.
    const more = mode === "append" ? diffs[old] : undefined;
    const next: Diff = { path, oldText: more ? (more.oldText === null ? null : more.oldText + (oldText ?? "")) : oldText, newText: (more?.newText ?? "") + newText };
    if (old >= 0) diffs[old] = next;
    else diffs.push(next);
    upsert(t, "tool", key, env, { diffs, title: at?.title ?? `Edit ${path}`, status: at?.status ?? "completed", toolKind: at?.toolKind ?? "edit" });
  } else if (type === "terminal") {
    const key = str(content.tool_call_id) ?? str(e.activity_id) ?? `seq${env.seq}`;
    const owner = t.items.find((item) => item.kind === "tool" && (item.key === key || item.args?.terminal_id === key));
    const id = owner?.key ?? key;
    const before = owner?.output ?? "";
    const output = str(content.output) ?? "";
    upsert(t, "tool", id, env, {
      output: mode === "append" ? before + output : output,
      title: owner?.title ?? str(content.command) ?? "Terminal",
      status: owner?.status ?? "completed",
      toolKind: owner?.toolKind ?? "execute",
    });
  }
}

/** The command an `execute` tool call runs, or what an approval would run; null when it names none. */
export function commandOf(item: Pick<Item, "args" | "toolKind" | "title">): string | null {
  const args = item.args ?? {};
  const command = args.command ?? args.cmd;
  if (typeof command === "string") return command;
  if (Array.isArray(command)) return command.map(String).join(" ");
  return null;
}

/** A run's own time, from its start to its end, in milliseconds; 0 without both. */
function spanMs(item: Pick<Item, "startedAt" | "endedAt">): number {
  if (!item.startedAt || !item.endedAt) return 0;
  const ms = Date.parse(item.endedAt) - Date.parse(item.startedAt);
  return Number.isFinite(ms) && ms > 0 ? ms : 0;
}

/** "85s", "4m 10s", "1h 2m": how long a run worked, with the runs it went on from; "" without both times. */
export function workedFor(item: Pick<Item, "startedAt" | "endedAt" | "earlierMs">): string {
  if (!item.startedAt || !item.endedAt) return "";
  const ms = Date.parse(item.endedAt) - Date.parse(item.startedAt) + (item.earlierMs ?? 0);
  if (!Number.isFinite(ms) || ms < 0) return "";
  const s = Math.max(1, Math.round(ms / 1000));
  if (s < 60) return `${s}s`;
  const m = Math.floor(s / 60);
  if (m < 60) return s % 60 ? `${m}m ${s % 60}s` : `${m}m`;
  return `${Math.floor(m / 60)}h ${m % 60}m`;
}

/** A line diff of two texts, with at most `context` unchanged lines kept around each change. A new file
 * (`old` null) is all added lines. */
export function diffLines(old: string | null, next: string, context = 3): DiffLine[] {
  const split = (s: string) => (s === "" ? [] : (s.endsWith("\n") ? s.slice(0, -1) : s).split("\n"));
  const b = split(next);
  if (old === null) return b.map((text) => ({ op: "+", text }));
  const a = split(old);
  const lines: DiffLine[] = [];
  let i = 0;
  for (const change of [...lineChanges(a, b), { from: a.length, to: a.length, at: b.length, end: b.length }]) {
    for (; i < change.from; i += 1) lines.push({ op: " ", text: a[i]! });
    // Removed lines first, then the lines that replace them (as `git diff` reads).
    for (; i < change.to; i += 1) lines.push({ op: "-", text: a[i]! });
    for (let j = change.at; j < change.end; j += 1) lines.push({ op: "+", text: b[j]! });
  }
  // Keep the changed lines and `context` unchanged lines on either side of each.
  const keep = lines.map((l, at) => l.op !== " " || lines.slice(Math.max(0, at - context), at + context + 1).some((n) => n.op !== " "));
  return lines.filter((_, at) => keep[at]);
}

/** Applies one envelope. Returns false when it was already applied (seq at or below the last). */
export function apply(t: Transcript, env: Envelope): boolean {
  if (typeof env.seq !== "number" || env.seq <= t.lastSeq) return false;
  t.lastSeq = env.seq;
  track(t, env);
  if (env.ts) t.lastAt = env.ts;
  const e = env.event as E;
  const run = env.run_id ?? `seq${env.seq}`;
  switch (env.event.type) {
    case "UserMessage":
      upsert(t, "user", str(e.message_id) ?? `seq${env.seq}`, env, { text: textOf(e.parts, t.idea ? "beside" : "anywhere"), files: filesOf(e.parts, t.idea ? "beside" : "anywhere"), by: authorOf(e.author) });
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
    case "ToolCallStart": {
      retire(t, str(e.tool_call_id), env.task_id ?? undefined);
      // It comes again for a step whose title, kind or status changed, with those alone: the rest stays.
      const key = str(e.tool_call_id) ?? `seq${env.seq}`;
      const at = t.items.find((item) => item.id === `tool:${key}`);
      const title = str(e.title);
      const locations = Array.isArray(e.locations) ? (e.locations as E[]).map((l) => str(l.path)).filter((p): p is string => !!p) : at?.paths;
      upsert(t, "tool", key, env, {
        title: title !== undefined ? renamed(at?.title, title) : (at?.title ?? key),
        status: str(e.status) ?? at?.status ?? "pending",
        toolKind: str(e.kind) ?? at?.toolKind,
        paths: locations ?? [],
        task: env.task_id ?? undefined,
      });
      break;
    }
    case "ToolCallArgs":
      if (e.raw_input && typeof e.raw_input === "object") {
        upsert(t, "tool", str(e.tool_call_id) ?? `seq${env.seq}`, env, { args: clone(e.raw_input) as Record<string, unknown> });
      }
      break;
    case "ToolCallEnd": {
      const named = namedOf(e.files);
      upsert(t, "tool", str(e.tool_call_id) ?? `seq${env.seq}`, env, { status: str(e.status) ?? "completed", ...(named ? { named } : {}) });
      break;
    }
    case "ToolCallResult": {
      const result = textOf(e.content);
      upsert(t, "tool", str(e.tool_call_id) ?? `seq${env.seq}`, env, { result });
      // A write the agent's own rules refused (Teumi's write-protected files, M7-012e): no question
      // was asked, so the task would read as Done with nothing said.
      const blocked = blockedWrite(result);
      if (blocked) upsert(t, "note", `blocked:${str(e.tool_call_id) ?? env.seq}`, env, { text: blocked, status: "error" });
      break;
    }
    case "Activity":
      activity(t, e, env);
      break;
    case "Interrupt": {
      const step = t.items.find((item) => item.id === `tool:${str(e.tool_call_id)}`);
      upsert(t, "interrupt", str(e.interrupt_id) ?? `seq${env.seq}`, env, {
        title: str(e.title),
        message: str(e.message),
        interruptKind: str(e.kind),
        toolCallId: str(e.tool_call_id),
        toolKind: step?.toolKind,
        options: Array.isArray(e.options) ? (e.options as Item["options"]) : [],
        outcome: null,
      });
      break;
    }
    case "InterruptResolved":
      upsert(t, "interrupt", str(e.interrupt_id) ?? `seq${env.seq}`, env, {
        outcome: (e.outcome as Item["outcome"]) ?? { type: "resolved" },
        by: authorOf(e.resolved_by),
      });
      break;
    case "RunStarted": {
      const before = t.items.find((item) => item.id === `run:${run}`);
      // Jan 1 (live run): a run that goes on after an answer is a new run, so "Worked for" counted
      // only the seconds after the answer ("Worked for 1s" after two minutes of work). It counts
      // the time the run it goes on from worked too, not the time it waited for the answer.
      const parent = str(e.parent_run_id);
      const from = parent ? t.items.find((item) => item.id === `run:${parent}`) : undefined;
      const earlier = from ? (from.earlierMs ?? 0) + spanMs(from) : before?.earlierMs;
      upsert(t, "run", run, env, { status: "running", startedAt: before?.startedAt ?? env.ts, endedAt: undefined, ...(earlier ? { earlierMs: earlier } : {}) });
      break;
    }
    case "RunFinished": {
      t.restarted = false;
      const outcome = e.outcome as E | undefined;
      settle(t, run, env, { status: outcome?.type === "interrupt" ? "interrupted" : "finished", asks: outcome?.stop_reason === "needs_person" });
      break;
    }
    case "RunError":
      // The turn that was lost with the computer ends this way right after it comes back.
      if (e.code !== "runner_restarted") t.restarted = false;
      // Stopped on purpose is no error, and does not read as one.
      settle(t, run, env, { status: e.reason === "cancelled" ? "stopped" : "error", message: str(e.message) ?? str(e.code) });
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
    case "Custom": {
      // Why a run ended with no pull request for a repo (M7-012e, M1A-017a): a line at its end.
      const value = (e.value ?? {}) as E;
      const repo = str(value.repo) ?? "the repo";
      if (e.name === "pr_unchanged") upsert(t, "note", `pr:${repo}:${env.seq}`, env, { text: `No files changed in ${repo}, so there's no pull request.` });
      // Dec 29: a repo the workspace could not clone was never explained. Keyed by repo, not seq:
      // a prompt delivered again sends it again, and the page says it once.
      if (e.name === "repo_clone_failed") upsert(t, "note", `clone:${repo}`, env, { text: `Laelaps couldn't clone ${repo}, so it isn't in this workspace: ${str(value.reason) ?? "unknown error"}`, status: "error" });
      if (e.name === "pr_failed") upsert(t, "note", `pr:${repo}:${env.seq}`, env, { text: prFailedText(repo, value), status: "error", ...(str(value.code) ? { code: str(value.code) } : {}) });
      if (e.name === "runner_restarted") t.restarted = true;
      // The conversation was gone where the agent works, so the hub sent the message once more, with
      // what was said before. A message that can't go again ends as an error of its own.
      if (e.name === "message_resent") {
        const count = (key: string) => (typeof value[key] === "number" ? (value[key] as number) : 0);
        const lost = { turns: count("turns"), left: count("left_out"), restarted: t.restarted === true };
        upsert(t, "note", `lost:${str(value.task_id) ?? env.seq}`, env, { text: lostWords(lost, "The agent", false), lost });
      }
      // Piece 34: the agent took a message in the middle of its work; it stands where it was read.
      if (e.name === "steer_delivered") {
        const key = str(value.message_id) ?? `seq${env.seq}`;
        const at = { ...env, task_id: str(value.task_id) ?? env.task_id };
        // Without words it is one this page has already.
        const words = textOf(value.parts, "anywhere");
        if (words || !t.items.some((item) => item.id === `user:${key}`)) upsert(t, "user", key, at, { text: words, during: true });
      }
      if (e.name === "question_withdrawn") {
        upsert(t, "note", `withdrawn:${env.seq}`, env, {
          text: "Nobody answered in time, so the agent took it as a no and went on.",
        });
      }
      // M1A-018c: the agent asked something Laelaps could not read; its step got a no.
      if (e.name === "agent_request_unreadable") {
        upsert(t, "note", `unreadable:${env.seq}`, env, {
          text: `The agent asked a question Laelaps couldn't read, so that step was refused: ${str(value.error) ?? "unknown error"}`,
          status: "error",
        });
      }
      break;
    }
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

/** What it means that the agent lost the conversation, and what the person can do. `files`: its files
 * are kept by backups (a cloud copy with a repo), so with a computer that started anew they are the
 * newest backup's. Only what the events show is said. */
export function lostWords(lost: NonNullable<Item["lost"]>, agent: string, files: boolean): string {
  const { turns, left } = lost;
  const some = (n: number) => (n === 1 ? "message" : `${n} messages`);
  const back =
    turns === 0 ? `${agent} lost this conversation and starts again from your message.`
    : left > 0 ? `${agent} lost this conversation and goes on from a note of your last ${some(turns)}. The ${some(left)} before ${left === 1 ? "is" : "are"} not in it, so say again what still matters.`
    : `${agent} lost this conversation and goes on from a note of all that was said.`;
  return files && lost.restarted ? `${back} Its files come from the newest backup: look through the changed files, and ask for anything that is missing.` : back;
}

// ---- what a person reads (standard §6 Transcript) ------------------------------------------------

/** A file the agent changed in one turn: its diffs, and the lines they add and remove. */
export type Changed = {
  path: string;
  diffs: Diff[];
  added: number;
  removed: number;
  /** Where it was before it moved. */
  from?: string;
  /** It is no longer there. */
  gone?: boolean;
  /** The agent named it as changed (or made) but sent none of its lines. */
  unseen?: "new" | "changed";
};

/** The transcript as it is drawn: a message, an answer or a failure is its own block; the steps
 * between them fold into one; a turn's plan and changed files come after its last answer. */
export type Block =
  | { id: string; kind: "item"; item: Item }
  | { id: string; kind: "steps"; items: Item[] }
  | { id: string; kind: "plan"; points: PlanPoint[] }
  | { id: string; kind: "changed"; files: Changed[] };

/** A message that starts a turn, not one the agent took while it worked. */
const starts = (item: Item) => item.kind === "user" && !item.during;
const isStep = (item: Item) => item.kind === "tool" || item.kind === "reasoning" || item.kind === "subagent";
const going = (status: string | undefined) => status === "in_progress" || status === "pending" || status === "running";

/** The lines a diff adds and removes, counted once per diff (every event reads the transcript). */
const counted = new WeakMap<Diff, { added: number; removed: number }>();
export function countLines(diff: Diff): { added: number; removed: number } {
  const known = counted.get(diff);
  if (known) return known;
  const lines = diffLines(diff.oldText, diff.newText, 0);
  const count = { added: lines.filter((l) => l.op === "+").length, removed: lines.filter((l) => l.op === "-").length };
  counted.set(diff, count);
  return count;
}

/** The files `items` changed, in the order first touched. */
/** The folder that names are told from: what is left of a diff's path when a name is cut off its end. */
function rootOf(diffs: Diff[], names: { path: string }[]): string {
  // The longest name that ends a diff's path is that file's own: "lib.rs" may be another file than "src/lib.rs".
  let best = "";
  for (const diff of diffs) {
    if (!diff.path.startsWith("/")) continue;
    for (const named of names)
      if (named.path.length > best.length && diff.path.endsWith(`/${named.path}`)) best = named.path;
    if (best) return diff.path.slice(0, -best.length - 1);
  }
  return "";
}

/** ToolCallEnd's `files`, or undefined when it has none or not in that shape. */
function namedOf(value: unknown): Item["named"] {
  if (!value || typeof value !== "object") return undefined;
  const { files, more } = value as { files?: unknown; more?: unknown };
  if (!Array.isArray(files)) return undefined;
  const list = files.flatMap((f) => {
    const path = f && typeof f === "object" ? str((f as { path?: unknown }).path) : undefined;
    return path ? [{ path, new: (f as { new?: unknown }).new === true }] : [];
  });
  return { files: list, more: typeof more === "number" && Number.isFinite(more) && more > 0 ? Math.floor(more) : 0 };
}

export function changedFiles(items: Item[]): Changed[] {
  const files = new Map<string, Changed>();
  for (const item of items) {
    // A call tells its diff before it writes, also while it waits for a yes: nothing has changed yet,
    // and after a no (it ends as failed) nothing ever did.
    if (item.status === "failed" || going(item.status)) continue;
    // An edit that takes a passage out leaves nothing in its place, and the file stays.
    const takes = item.toolKind === "delete" || item.toolKind === "move" || item.toolKind === "execute" || !!commandOf(item);
    for (const diff of item.diffs ?? []) {
      const file = files.get(diff.path) ?? { path: diff.path, diffs: [], added: 0, removed: 0 };
      const { added, removed } = countLines(diff);
      files.set(diff.path, { ...file, diffs: [...file.diffs, diff], added: file.added + added, removed: file.removed + removed, gone: takes && diff.newText === "" && (diff.oldText ?? "") !== "" });
    }
    // The files it named past its diffs: in the list, with no lines to show. Teumi names them from its
    // folder and tells its diffs' paths whole, so a name is put under the folder that a diff shows.
    const names = item.named?.files ?? [];
    const root = names.length > 0 ? rootOf(item.diffs ?? [], names) : "";
    for (const named of names) {
      const path = root && !named.path.startsWith("/") ? `${root}/${named.path}` : named.path;
      if (files.has(path)) continue;
      files.set(path, { path, diffs: [], added: 0, removed: 0, unseen: named.new ? "new" : "changed" });
    }
  }
  return [...files.values()];
}

/** The step going on now, if any: the last tool call of the run, still open. */
export function currentStep(items: Item[]): Item | null {
  const last = [...items].reverse().find((item) => item.kind === "tool" || starts(item) || item.kind === "text");
  return last?.kind === "tool" && going(last.status) ? last : null;
}

/** The plan of the turn that is going on, if it has one. */
export function currentPlan(items: Item[]): PlanPoint[] | null {
  const last = items.filter((item) => starts(item) || (item.kind === "plan" && (item.plan ?? []).length > 0)).at(-1);
  return last?.plan ?? null;
}

/** "Plan: 2 of 5 done", "Plan: all 5 done". */
export function planLine(points: PlanPoint[]): string {
  const done = points.filter((point) => point.status === "completed").length;
  return done === points.length ? `Plan: ${done === 1 ? "done" : `all ${done} done`}` : `Plan: ${done} of ${points.length} done`;
}

/** The points of a long plan to show: around the one it is at, and how many are left out before and after. */
export function planWindow(points: PlanPoint[], max = 8): { before: number; shown: PlanPoint[]; after: number } {
  if (points.length <= max) return { before: 0, shown: points, after: 0 };
  const now = points.findIndex((point) => point.status !== "completed");
  const from = Math.max(0, Math.min((now < 0 ? points.length : now) - 2, points.length - max));
  return { before: from, shown: points.slice(from, from + max), after: points.length - from - max };
}

/** The items as blocks. `live`: a run is going on, so its current step and its plan are drawn by
 * themselves (the screen puts them last) and are left out here. */
export function blocks(items: Item[], live: boolean): Block[] {
  const out: Block[] = [];
  const now = live ? currentStep(items) : null;
  const planned = live ? currentPlan(items) : null;
  let turn: Item[] = [];
  let turnId = "start";
  const endTurn = () => {
    const points = turn.filter((item) => item.kind === "plan").at(-1)?.plan ?? [];
    if (points.length > 0 && points !== planned) out.push({ id: `plan:${turnId}`, kind: "plan", points });
    const files = changedFiles(turn);
    if (files.length > 0) out.push({ id: `changed:${turnId}`, kind: "changed", files });
    turn = [];
  };
  for (const item of items) {
    if (item === now) {
      turn.push(item);
      continue;
    }
    if (starts(item)) {
      endTurn();
      turnId = item.key;
    }
    turn.push(item);
    if (isStep(item)) {
      const last = out.at(-1);
      if (last?.kind === "steps") last.items.push(item);
      else out.push({ id: `steps:${item.id}`, kind: "steps", items: [item] });
      continue;
    }
    // An open question is asked where a message is typed, not here; a run shows only its end.
    if (item.kind === "interrupt" && !item.outcome) continue;
    if (item.kind === "run" && !["finished", "stopped", "error"].includes(item.status ?? "")) continue;
    if (item.kind === "text" && !item.text) continue;
    if (item.kind === "plan") continue;
    out.push({ id: item.id, kind: "item", item });
  }
  endTurn();
  return out;
}

const plural = (n: number, one: string, many = `${one}s`) => `${n} ${n === 1 ? one : many}`;

/** Whether a step has not ended (it runs, or waits for an answer). */
export const isGoing = (item: Item) => item.kind === "tool" && going(item.status);

/** What folded steps came to: "3 steps: 1 command, 2 files read"; a single one is just "1 command". */
export function stepsLine(items: Item[]): string {
  const tools = items.filter((item) => item.kind === "tool");
  if (tools.length === 0) return items.some((item) => item.kind === "subagent") ? plural(items.filter((i) => i.kind === "subagent").length, "helper") : "Thought it over";
  const of = (...kinds: string[]) => tools.filter((t) => kinds.includes(t.toolKind ?? (commandOf(t) ? "execute" : ""))).length;
  const parts = [
    [of("execute"), "command", "commands"],
    [of("read"), "file read", "files read"],
    [of("edit", "delete", "move"), "change", "changes"],
    [of("search"), "search", "searches"],
    [of("fetch"), "page opened", "pages opened"],
    [tools.filter((t) => t.status === "failed").length, "failed", "failed"],
  ] as [number, string, string][];
  const said = parts.filter(([n]) => n > 0).map(([n, one, many]) => plural(n, one, many));
  if (tools.length === 1 && said.length > 0) return said.join(", ");
  return `${plural(tools.length, "step")}${said.length > 0 ? `: ${said.join(", ")}` : ""}`;
}

/** The tools of a task about an idea (IDEA-003), in words. */
const IDEA_TOOLS: Record<string, { now: string; done: string; what: string; ask: string; writes?: boolean }> = {
  idea_read: { now: "Reading", done: "Read", what: "the page", ask: "Let Teumi read this idea?" },
  idea_read_talk: { now: "Reading", done: "Read", what: "the notes", ask: "Let Teumi read the notes?" },
  idea_save_page: { now: "Updating", done: "Updated", what: "the page", ask: "Let Teumi update the page?", writes: true },
  idea_save_thoughts: { now: "Keeping", done: "Kept", what: "what stood out in the notes", ask: "Let Teumi keep what it picked out?", writes: true },
  idea_save_sketch: { now: "Building", done: "Built", what: "a sketch", ask: "Let Teumi add this sketch?", writes: true },
  idea_read_sketch: { now: "Reading", done: "Read", what: "a sketch", ask: "Let Teumi read a sketch?" },
  idea_detour: { now: "Changing", done: "Changed", what: "the side thoughts", ask: "Let Teumi change the side thoughts?", writes: true },
  idea_suggest: { now: "Suggesting", done: "Suggested", what: "a change to the page", ask: "Let Teumi suggest a change?" },
  idea_comment: { now: "Leaving", done: "Left", what: "a comment on the page", ask: "Let Teumi comment on the page?" },
  idea_bring_back: { now: "Bringing back", done: "Brought back", what: "part of a side thought", ask: "Let Teumi bring this back from a side thought?", writes: true },
};
/** Only a step that is one of these tools, never one that names it: a command can have any title. Agents
 * put the tool's name first, as "mcp__fleet__idea_read" (Claude Code, and Teumi up to 0.1.18, which
 * says no more of a step than that) or as "fleet idea_read" with the kind "other" (Teumi since). */
export function ideaTool(item: Pick<Item, "title" | "toolKind" | "args">) {
  if (commandOf(item as Item)) return undefined;
  const [, before, name] = /^(mcp__fleet__|fleet )(idea_(?:read_talk|read_sketch|read|save_page|save_thoughts|save_sketch|detour|suggest|comment|bring_back))(?=$| \{)/.exec(item.title ?? "") ?? [];
  const kind = item.toolKind ?? "";
  if (!name || (before === "fleet " ? kind !== "other" : !["", "other", "read"].includes(kind))) return undefined;
  return IDEA_TOOLS[name];
}
/** What an idea's task waits for, for a list ("Wants to update the page"), or null. A list has only the
 * title, and a command can have any title, so a yes is never given there: only beside the step. */
export function ideaWaits(title: string | undefined): string | null {
  const [, name] = /^(?:mcp__fleet__|fleet )(idea_(?:read_talk|read_sketch|read|save_page|save_thoughts|save_sketch|detour|suggest|comment|bring_back))(?=$| \{)/.exec(title ?? "") ?? [];
  const tool = name ? IDEA_TOOLS[name] : undefined;
  return tool ? tool.ask.replace(/^Let Teumi (.*)\?$/, "Wants to $1") : null;
}

/** "update the page": what a yes was to, in the line that stays of an answered question. */
export const askedFor = (item: Item): string | null => ideaTool(item)?.ask.replace(/^Let Teumi (.*)\?$/, "$1") ?? null;

/** One step in words: what it does ("Running", "Reading") or did ("Ran", "Read"), and to what. */
export function stepWords(item: Item): { verb: string; what: string } {
  const now = going(item.status);
  const idea = ideaTool(item);
  if (idea) return { verb: now ? idea.now : idea.done, what: idea.what };
  if (item.title?.startsWith("subagent: ") && !commandOf(item)) return { verb: "Helper", what: item.title.slice("subagent: ".length) };
  const command = commandOf(item);
  const path = item.paths?.[0] ?? item.diffs?.[0]?.path;
  const kind = item.toolKind ?? (command ? "execute" : "");
  if (kind === "execute" && command) return { verb: now ? "Running" : "Ran", what: command };
  if (kind === "read" && path) return { verb: now ? "Reading" : "Read", what: path };
  if (kind === "edit" && path) return { verb: now ? "Changing" : "Changed", what: path };
  if (kind === "delete" && path) return { verb: now ? "Deleting" : "Deleted", what: path };
  return { verb: "", what: item.title ?? item.key };
}

/** What a run's end in an error comes to. */
export type Failure = {
  title: string;
  meaning: string;
  /** Only a new sign-in helps. */
  signin: boolean;
  /** Sending the same message again may well help. */
  again?: boolean;
  /** It didn't start and nobody said why: the sign-in is worth a look. */
  start?: boolean;
  /** The message is Laelaps' own and `title` and `meaning` say all of it: it isn't shown under them. */
  told?: boolean;
};

/** How the cloud's runner says that an agent's session ended (crates/runner): whether it had read the
 * message, and why it ended. Anywhere in the message: the hub puts the runner's code in front
 * ("harness_missing: the agent's session ended before it read this: …"). */
const SESSION_ENDED = /(could not attach: |the agent's session ended before it (read|answered) this: )?the agent('s sign-in was refused or has expired| isn't signed in in this workspace| did not start in time| stopped)\./i;

/** A run that ended in an error, in plain words: what happened and what it means. The agent's own
 * words go under it, whole. */
export function failureOf(item: Pick<Item, "message">, agent: string): Failure {
  const said = item.message ?? "";
  const name = agent || "The agent";
  // The hub's own words for a message whose computer couldn't be woken (`wake_failed_reason` and
  // `read_wake_answer` in crates/hub/src/workspace_do/keepalive.rs). First: the cause in them can name
  // a limit or a start that failed, and neither is the agent's.
  if (/^(wake_failed: )?Laelaps could not wake this workspace\b/.test(said)) {
    return { title: "Laelaps couldn't wake its computer", meaning: "Your message is saved, but it didn't run. Send it again to try once more.", signin: false, again: true };
  }
  if (/^(wake_failed: )?this workspace was archived or deleted\b/.test(said)) {
    return { title: "Its computer is gone", meaning: "It was archived or deleted, so your message didn't run. Start a new task to go on.", signin: false, told: true };
  }
  if (/^(wake_failed: )?this workspace's owner can no longer start it\b/.test(said)) {
    return { title: "Its computer can't be started", meaning: "The person it belongs to can't start it any more, so your message didn't run. Start a new task to go on.", signin: false, told: true };
  }
  // The hub's own words for a turn whose computer started anew (`RUN_LOST_MESSAGE` in crates/hub/src/threads/core.rs).
  if (/\bworkspace restarted before this turn finished\b/.test(said)) {
    return { title: "Its computer restarted", meaning: "It stopped in the middle of this. Your message is saved: send it again to go on.", signin: false, again: true, told: true };
  }
  const ended = SESSION_ENDED.exec(said);
  if (ended) {
    const why = ended[3]!.toLowerCase();
    // With more in front than a code, the rest is worth reading too.
    const told = /^([a-z_]+: )?$/.test(said.slice(0, ended.index));
    const unread = ended[2]?.toLowerCase() === "read" || ended[1]?.toLowerCase().startsWith("could not attach") === true;
    const kept = unread ? "It never began on your message, which is saved." : "It stopped before it could finish. Your message and what it did so far are saved.";
    // Teumi without a sign-in stops before it reads anything, and the runner may not know why.
    const check = unread ? " If it ends the same way, check the sign-in." : "";
    if (why.includes("refused")) return { title: `${name}'s sign-in has ended`, meaning: `It was refused, or it is too old. ${kept}`, signin: true, again: true, told };
    if (why.includes("signed in")) return { title: `${name} isn't signed in`, meaning: kept, signin: true, again: true, told };
    if (why.includes("start")) return { title: `${name} didn't start in time`, meaning: `${kept} Sending it again often helps.${check}`, signin: false, again: true, start: unread, told };
    return { title: `${name} stopped by itself`, meaning: `${kept} Send it again to go on.${check}`, signin: false, again: true, start: unread, told };
  }
  if (/\b(token|context|input)[ -](budget|window|limit)\b|budget exceeded|(prompt|input|conversation|context) (is )?too long/i.test(said)) {
    return { title: "This conversation is too long to go on", meaning: "What it did so far is kept. Start a new conversation to go on.", signin: false };
  }
  if (/^unknown_thread\b/.test(said)) {
    return { title: "The computer no longer knows this conversation", meaning: "It came back without it. Your message is saved. Start a new conversation to go on.", signin: false };
  }
  // The hub keeps the conversation and goes on in it (`SESSION_LOST_MESSAGE` in crates/hub/src/threads/core.rs).
  if (/\blost its record of this (conversation|task)\b/.test(said)) {
    return { title: "The computer no longer knows this conversation", meaning: "It came back without it, so your message didn't run. Send it again to go on.", signin: false };
  }
  if (/credit balance|extra usage|billing/i.test(said)) {
    return { title: "The plan has no usage left", meaning: "It stopped here. Add usage on the account it runs on, or ask again when the plan's limit starts over. Your message is saved.", signin: false };
  }
  if (/organi[sz]ation has disabled|permission_error|\b403\b/i.test(said) && !/revoked|expired/i.test(said)) {
    return { title: `${agent || "The agent"}'s account isn't allowed to do this`, meaning: "The account it is signed in with was refused. Whoever runs that account can allow it. Your message is saved.", signin: false };
  }
  // On a person's own computer it signs in there: nothing here can do it.
  if (/not signed in|\/auth\b/i.test(said)) {
    return { title: `${agent || "The agent"} isn't signed in`, meaning: "It stopped before it could go on. On your own computer, open teumi in a terminal, type /auth and sign in, then ask again. Your message is saved.", signin: true };
  }
  if (/authentication|unauthori[sz]ed|oauth|not logged in|log ?in again|sign ?in again|invalid.{0,12}(api|x-api).?key|\b401\b/i.test(said)) {
    return { title: `${agent || "The agent"} isn't signed in any more`, meaning: "It stopped before it could go on. Your message is saved.", signin: true };
  }
  if (/usage limit|rate.?limit|too many requests|quota|\b429\b/i.test(said)) {
    return { title: "The plan's limit is used up for now", meaning: "It stopped here. Your message is saved, so you can send it again later.", signin: false };
  }
  // "cannot start: anthropic: request failed" is what Teumi 0.1.21 prints without a sign-in, and for other
  // faults in its settings too: no word on which.
  if (/\b(could not|cannot) start\b|\bdid not start within\b|\bsession ended before it (read|answered) this\b/i.test(said)) {
    return { title: `${name} didn't start`, meaning: "Your message is saved. Send it again. If it ends the same way, check the sign-in first.", signin: false, again: true, start: true };
  }
  return { title: "It stopped with an error", meaning: "What it did so far is kept. You can send another message to go on.", signin: false };
}

// ---- answers (standard §6 Question) ----

type Option = { option_id: string; name: string; kind?: string };
export const allows = (o: Option) => /^allow|^approve|^accept/i.test(o.kind ?? "") || /^(allow|approve|yes|accept)/i.test(o.name);
const always = (o: Option) => /always/i.test(o.kind ?? "") || /always/i.test(o.name);
/** Yes once, then yes always, then no. */
export const rank = (o: Option) => (!allows(o) ? 2 : always(o) ? 1 : 0);

/** An answer as a whole sentence. Agents name theirs "Allow", "Always Allow", "Reject"; a name that
 * says more than that is kept, and so is every name when two options would read the same. */
export function choiceOf(option: Option, all: Option[]): string {
  const plain = /^(allow|approve|accept|yes|deny|reject|decline|no|cancel)?[ ,]*(once|always|for this session|this time)?[ ,]*(allow|approve|deny|reject)?$/i.test(option.name.trim());
  const say = (o: Option) => (allows(o) ? (always(o) ? "Yes, and don't ask again" : "Yes, this once") : always(o) ? "No, and don't ask again" : "No");
  if (!plain || all.filter((o) => say(o) === say(option)).length > 1) return option.name;
  return say(option);
}

/** What became of an answered approval, in words: the answer chosen ("Yes, this once", "No"), or
 * "Expired", "Cancelled", "Declined", "Answered". */
export function outcomeOf(item: Pick<Item, "outcome" | "options">): string {
  const outcome = item.outcome;
  if (!outcome) return "";
  const chosen = item.options?.find((o) => o.option_id === outcome.option_id);
  if (chosen) return choiceOf(chosen, item.options ?? []);
  if (outcome.type === "expired") return "Expired";
  if (outcome.type === "cancelled") return "Cancelled";
  if (outcome.type === "declined") return "Declined";
  return "Answered";
}

/** A run's end in a line: "Worked for 85s", "Paused · waiting for you", "Stopped. …", "Failed: …". */
export function footerOf(item: Item): string {
  if (item.status === "running") return "Working…";
  if (item.status === "interrupted" || (item.status === "finished" && item.asks)) return "Paused · waiting for you";
  if (item.status === "stopped") return "Stopped. What it did until then is kept.";
  if (item.status === "error") return `Failed: ${item.message ?? "error"}`;
  const took = workedFor(item);
  return took ? `Worked for ${took}` : "Done";
}

/** The line a screen reader (and the plain-text copy) reads for an item, or null for items the
 * screen leaves out. */
export function lineOf(item: Item, by = ""): string | null {
  switch (item.kind) {
    case "user":
      return `${by || "You"}: ${[item.text ?? "", item.files?.length ? `[${item.files.join(", ")}]` : ""].filter(Boolean).join(" ")}`;
    case "text":
      return `Agent: ${item.text ?? ""}`;
    case "reasoning":
      return `Thinking: ${item.text ?? ""}`;
    case "tool":
      return `${item.title ?? item.key}: ${item.status ?? ""}`;
    case "interrupt":
      return item.outcome ? `${item.title ?? "Approval"}: ${outcomeOf(item)}${by ? ` (${by})` : ""}` : `${item.title ?? "Approval"}: waiting for you`;
    case "run":
      return footerOf(item);
    case "subagent":
      return `Subagent ${item.name ?? item.key}: ${item.status ?? ""}`;
    case "note":
      return item.text ?? null;
    case "plan":
      return item.plan?.length ? planLine(item.plan) : null;
    default:
      return null;
  }
}
