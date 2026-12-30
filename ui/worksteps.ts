// A task's work as steps (docs/ux/steps.md): each says why it was done, which tools it used and what it
// changed. A step is a point of the agent's plan; without a plan, what the agent said before it set to
// work. The list grows with the steps, never with the files. Teumi's terminal has the same rules in
// Rust, and both pass docs/ux/steps-examples.json.

import { type Changed, changedFiles, commandOf, type Diff, type Item, isGoing, type PlanPoint } from "./transcript";
import { type FileIn, type FileKind, folderOf, type Hunk, hunksOf, looksFirst, sortFiles, type Sorted } from "./filekinds";

export type StepState = "working" | "done" | "failed" | "stopped" | "next";

/** One command, however often it ran. */
export type Ran = { command: string; times: number; failed: number; /** How its last run ended. */ last: "ok" | "failed" | "going"; items: Item[] };

export type WorkStep = {
  id: string;
  name: string;
  /** Where the name is from: the plan, the agent's own words, or only what it did. */
  from: "plan" | "words" | "did";
  /** Why it was done, in the agent's words; "" when it gave no reason. */
  why: string;
  state: StepState;
  looked: Item[];
  changed: Changed[];
  ran: Ran[];
  /** Tools of other kinds (an MCP server's), by name. */
  used: Item[];
  helpers: Item[];
  /** What the agent thought on the way, where it says so. */
  thought: Item[];
  /** The call that is going on. */
  now: Item | null;
  /** What it did in words of ours: "Changed 118 files", "Ran cargo test", "Looked around". */
  did: string;
  /** Its calls, in order: the conversation puts its line after the last one. */
  items: Item[];
};

const starts = (item: Item) => item.kind === "user" && !item.during;
const isHelper = (item: Item) => item.kind === "subagent" || (item.kind === "tool" && !commandOf(item) && item.title?.startsWith("subagent: ") === true);
const isWork = (item: Item) => item.kind === "tool" || item.kind === "subagent";
const failed = (item: Item) => item.status === "failed" || item.status === "error";
const plural = (n: number, one: string, many = `${one}s`) => `${n.toLocaleString("en-US")} ${n === 1 ? one : many}`;

const NAME_MAX = 60;
const WHY_MAX = 200;

/** `text` in at most `max` characters, cut between words. */
export function clip(text: string, max: number): string {
  if (text.length <= max) return text;
  const at = text.slice(0, max).lastIndexOf(" ");
  return `${text.slice(0, at > max / 2 ? at : max - 1).replace(/[\s,;:.]+$/, "")}…`;
}

/** An agent's words on one line, without Markdown's marks. */
const plain = (text: string) =>
  text
    .replace(/```[\s\S]*?(```|$)/g, " ")
    .replace(/^\s*(#{1,6}|[-*+]|\d+[.)]|>)\s+/gm, "")
    .replace(/\[([^\]]*)\]\([^)]*\)/g, "$1")
    .replace(/(\*\*|__|`)/g, "")
    .replace(/\s+/g, " ")
    .trim();

/** The first sentence of `text`, and the rest. A stop inside a name ("auth.rs", "v0.2") ends none. */
export function firstSentence(text: string): [string, string] {
  const found = /[.!?:](?=\s+[A-Z0-9“"'`(]|\s*$)/.exec(text);
  if (!found) return [text, ""];
  return [text.slice(0, found.index + (found[0] === "!" || found[0] === "?" ? 1 : 0)), text.slice(found.index + 1).trim()];
}

/** Every command of a step once, in the order first run. */
function ranOf(items: Item[]): Ran[] {
  const out = new Map<string, Ran>();
  for (const item of items) {
    const command = commandOf(item) ?? item.title ?? item.key;
    const key = command.replace(/\s+/g, " ").trim();
    const ran = out.get(key) ?? { command: key, times: 0, failed: 0, last: "ok", items: [] };
    out.set(key, {
      ...ran,
      times: ran.times + 1,
      failed: ran.failed + (failed(item) ? 1 : 0),
      last: isGoing(item) ? "going" : failed(item) ? "failed" : "ok",
      items: [...ran.items, item],
    });
  }
  return [...out.values()];
}

type Draft = Pick<WorkStep, "id" | "name" | "from" | "why"> & { items: Item[]; thought: Item[]; status?: PlanPoint["status"] };

const LOOKS = new Set(["read", "search", "fetch"]);
const WRITES = new Set(["edit", "delete", "move"]);

function finish(draft: Draft, state: StepState): WorkStep {
  const tools = draft.items.filter((item) => item.kind === "tool" && !isHelper(item));
  const kindOf = (item: Item) => item.toolKind ?? (commandOf(item) ? "execute" : "");
  const step = {
    id: draft.id,
    from: draft.from,
    why: draft.why,
    state,
    looked: tools.filter((item) => LOOKS.has(kindOf(item))),
    changed: changedFiles(draft.items),
    ran: ranOf(tools.filter((item) => kindOf(item) === "execute")),
    used: tools.filter((item) => !LOOKS.has(kindOf(item)) && !WRITES.has(kindOf(item)) && kindOf(item) !== "execute" && kindOf(item) !== "think"),
    helpers: draft.items.filter(isHelper),
    thought: draft.thought,
    now: state === "working" ? (draft.items.filter(isGoing).at(-1) ?? null) : null,
    items: draft.items,
  };
  const did = didLine(step);
  return { ...step, did, name: draft.name || did };
}

/** What a step with no words of its own did: "Changed 118 files". */
function didLine(step: Pick<WorkStep, "changed" | "ran" | "helpers" | "used">): string {
  if (step.changed.length > 0) return `Changed ${plural(step.changed.length, "file")}`;
  if (step.ran.length === 1) return clip(`Ran ${step.ran[0]!.command}`, NAME_MAX);
  if (step.ran.length > 1) return `Ran ${plural(step.ran.length, "command")}`;
  if (step.helpers.length > 0) return `Started ${plural(step.helpers.length, "helper")}`;
  if (step.used.length > 0) return `Used ${plural(step.used.length, "tool")}`;
  return "Looked around";
}

/** The steps of one turn, from its items. `running`: the turn goes on. */
export function turnSteps(items: Item[], running: boolean): WorkStep[] {
  const plan = items.filter((item) => item.kind === "plan").at(-1)?.plan ?? [];
  const planned = new Map(plan.map((point) => [point.text, point]));
  const run = items.filter((item) => item.kind === "run").at(-1);
  const drafts: Draft[] = [];
  const byPoint = new Map<string, Draft>();
  /** The agent's words since the last thing it did. */
  let said = "";
  let last: Draft | null = null;
  /** Thoughts belong to the call they led to. */
  let thoughts: Item[] = [];
  for (const item of items) {
    if (item.kind === "reasoning") {
      if (item.text) thoughts.push(item);
      continue;
    }
    if (item.kind === "text" && item.text) {
      const words = plain(item.text);
      if (words) said = said ? `${said} ${words}` : words;
      continue;
    }
    if (!isWork(item)) continue;
    if (item.point !== undefined) {
      let draft = byPoint.get(item.point);
      if (!draft) {
        draft = { id: `step:${item.point}`, name: item.point, from: "plan", why: clip(said, WHY_MAX), items: [], thought: [], status: planned.get(item.point)?.status ?? "completed" };
        byPoint.set(item.point, draft);
        drafts.push(draft);
      }
      // Words came later: the first ones that did are the reason.
      if (!draft.why && said) draft.why = clip(said, WHY_MAX);
      last = draft;
    } else if (said || !last || last.from === "plan") {
      const [name, rest] = firstSentence(said);
      last = { id: `step:${item.id}`, name: clip(name, NAME_MAX), from: said ? "words" : "did", why: clip(name.length > NAME_MAX ? said : rest, WHY_MAX), items: [], thought: [] };
      drafts.push(last);
    }
    last!.items.push(item);
    last!.thought.push(...thoughts);
    thoughts = [];
    said = "";
  }
  last?.thought.push(...thoughts);
  // The plan's own order, with what stood before it or left it where it began.
  const order = drafts.filter((draft) => draft.from !== "plan" || !planned.has(draft.name));
  for (const point of plan) {
    const id = `step:${point.text}`;
    const draft = byPoint.get(point.text) ?? { id, name: point.text, from: "plan" as const, why: "", items: [], thought: [], status: point.status };
    if (!order.some((d) => d.id === id)) order.push({ ...draft, status: point.status });
  }
  const working = running ? (order.find((d) => d.status === "in_progress") ?? order.filter((d) => d.items.length > 0).at(-1)) : undefined;
  const ended = [...order].reverse().find((d) => d.items.length > 0);
  return order.map((draft) => {
    const over = run?.status === "error" ? "failed" : run?.status === "stopped" ? "stopped" : null;
    const state: StepState =
      draft === working ? "working"
      : draft.status === "pending" && draft.items.length === 0 ? "next"
      : draft.status === "completed" ? "done"
      : over && (draft.status === "in_progress" || (draft.status === undefined && draft === ended)) ? over
      : draft.status === "in_progress" ? "stopped"
      : "done";
    return finish(draft, state);
  });
}

/** A question and the steps that answered it; `id` is the question's key ("start" without one). */
export type WorkTurn = { id: string; words: string; steps: WorkStep[] };

/** The turns of a task that did something. */
export function workTurns(items: Item[], running: boolean): WorkTurn[] {
  const turns: Item[][] = [];
  for (const item of items) {
    if (starts(item) || turns.length === 0) turns.push([]);
    turns.at(-1)!.push(item);
  }
  return turns
    .map((turn, at) => ({ id: starts(turn[0]!) ? turn[0]!.key : "start", words: starts(turn[0]!) ? plain(turn[0]!.text ?? "") : "", steps: turnSteps(turn, running && at === turns.length - 1) }))
    .filter((turn) => turn.steps.length > 0);
}

// ---- the files --------------------------------------------------------------------------------

/** Files as the panel lists them: the few to read by folder, then the rest by kind. */
export type FileGroups = {
  count: number;
  added: number;
  removed: number;
  kinds: Record<FileKind, Changed[]>;
  /** The files to read, those to look at first apart, then folder by folder. */
  folders: { folder: string; first?: boolean; files: Changed[] }[];
  sorted: Sorted;
  /** Files among the folded ones that got the shared change and are CI, packages and the like. */
  risky: number;
};

/** The hunks of a diff, worked out once: every event of a task reads them. */
const known = new WeakMap<Diff, Hunk[]>();
export function cachedHunks(diff: Diff): Hunk[] {
  const hunks = known.get(diff) ?? hunksOf(diff);
  known.set(diff, hunks);
  return hunks;
}

/** What a changed file is to the sorting rules. */
const fileIn = (file: Changed): FileIn => ({
  path: file.path,
  hunks: file.diffs.flatMap(cachedHunks),
  ...(file.diffs.length > 0 && file.diffs.at(-1)!.newText === "" && (file.diffs.at(-1)!.oldText ?? "") !== "" ? { deleted: true } : {}),
});

const size = (file: Changed) => file.added + file.removed;

export function fileGroups(files: Changed[]): FileGroups {
  const sorted = sortFiles(files.map(fileIn));
  const kinds: Record<FileKind, Changed[]> = { read: [], same: [], moved: [], generated: [] };
  for (const file of files) kinds[sorted.kinds.get(file.path) ?? "read"].push(file);
  const byFolder = new Map<string, Changed[]>();
  for (const file of kinds.read) if (!sorted.first.has(file.path)) byFolder.set(folderOf(file.path), [...(byFolder.get(folderOf(file.path)) ?? []), file]);
  const bySize = (a: Changed, b: Changed) => size(b) - size(a) || (a.path < b.path ? -1 : 1);
  const folders = [...byFolder.entries()].sort(([a], [b]) => (a < b ? -1 : 1)).map(([folder, list]) => ({ folder, files: list.sort(bySize) }));
  const first = kinds.read.filter((file) => sorted.first.has(file.path)).sort((a, b) => (a.path < b.path ? -1 : 1));
  return {
    count: files.length,
    added: files.reduce((n, file) => n + file.added, 0),
    removed: files.reduce((n, file) => n + file.removed, 0),
    kinds,
    folders: first.length > 0 ? [{ folder: "Look here first", first: true, files: first }, ...folders] : folders,
    sorted,
    risky: kinds.same.filter((file) => looksFirst(file.path)).length,
  };
}

/** The steps that changed a file, counted from one. */
export const stepsOf = (path: string, steps: WorkStep[]): number[] => steps.flatMap((step, at) => (step.changed.some((file) => file.path === path) ? [at + 1] : []));

// ---- in words ---------------------------------------------------------------------------------

/** "4 searches, 17 files read". */
export function lookedLine(items: Item[]): string {
  const of = (kind: string) => items.filter((item) => item.toolKind === kind).length;
  return [
    [of("search"), "search", "searches"],
    [of("read"), "file read", "files read"],
    [of("fetch"), "page opened", "pages opened"],
  ]
    .filter(([n]) => (n as number) > 0)
    .map(([n, one, many]) => plural(n as number, one as string, many as string))
    .join(", ");
}

/** What came of one command: "3 times: 2 failed, last passed". "" for one that ran once and passed. */
export function ranLine(ran: Ran): string {
  if (ran.times === 1) return ran.last === "failed" ? "failed" : ran.last === "going" ? "running" : "";
  const times = ran.times === 2 ? "twice" : `${ran.times} times`;
  if (ran.last === "going") return ran.failed > 0 ? `${times}: ${ran.failed} failed, running again` : `${times}, running again`;
  if (ran.failed === 0) return times;
  if (ran.failed === ran.times) return `${times}, failed each time`;
  return ran.last === "ok" ? `${times}: ${ran.failed} failed, last passed` : `${times}: last one failed`;
}

/** How many commands of a step ended in a failure nobody ran again with success. */
export const notFixed = (step: WorkStep): number => step.ran.filter((ran) => ran.last === "failed").length;

/** "183 same change, 35 moved, 3 generated": what the files that are not listed one by one come to. */
export function foldedLine(kinds: Record<FileKind, { length: number }>): string {
  return [
    [kinds.same.length, "same change"],
    [kinds.moved.length, "moved"],
    [kinds.generated.length, "generated"],
  ]
    .filter(([n]) => (n as number) > 0)
    .map(([n, what]) => `${(n as number).toLocaleString("en-US")} ${what}`)
    .join(", ");
}

/** "Step 3 of 5", "5 steps", or "Step 3" where the agent made no plan. */
export function whereLine(steps: WorkStep[]): string {
  const at = steps.findIndex((step) => step.state === "working");
  if (at < 0) return plural(steps.length, "step");
  return steps.some((step) => step.from === "plan") ? `Step ${at + 1} of ${steps.length}` : `Step ${at + 1}`;
}
