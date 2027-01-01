// A task's work as steps (docs/ux/steps.md): each says why it was done, which tools it used and what it
// changed. A step is a point of the agent's plan; without a plan, what the agent said before it set to
// work. The list grows with the steps, never with the files. Teumi's terminal has the same rules in
// Rust, and both pass docs/ux/steps-examples.json.

import { type Changed, changedFiles, commandOf, countLines, type Diff, type Item, isGoing, type PlanPoint } from "./transcript";
import { type FileIn, type FileKind, folderOf, type Hunk, hunksOf, looksFirst, movedPairs, sortFiles, type Sorted } from "./filekinds";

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
  /** Files its commands changed beyond those that were told one by one. */
  unlisted: number;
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

type Draft = Pick<WorkStep, "id" | "name" | "from" | "why"> & { items: Item[]; thought: Item[]; status?: PlanPoint["status"]; blocked?: boolean };

/** A point the agent can't go on with comes as "Build (blocked)" (Teumi): it is the same point, stopped. */
const BLOCKED = / \(blocked\)$/;
const point = (p: PlanPoint): PlanPoint & { blocked: boolean } => ({ text: p.text.replace(BLOCKED, ""), status: p.status, blocked: BLOCKED.test(p.text) && p.status !== "completed" });

const LOOKS = new Set(["read", "search", "fetch"]);
const WRITES = new Set(["edit", "delete", "move"]);

function finish(draft: Draft, state: StepState, name: Short): WorkStep {
  const tools = draft.items.filter((item) => item.kind === "tool" && !isHelper(item));
  const kindOf = (item: Item) => item.toolKind ?? (commandOf(item) ? "execute" : "");
  const step = {
    id: draft.id,
    from: draft.from,
    why: draft.why,
    state,
    looked: tools.filter((item) => LOOKS.has(kindOf(item))),
    changed: filesOf(draft.items, name),
    unlisted: unlistedOf(draft.items),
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

// ---- which files -------------------------------------------------------------------------------

/** How a file is called on the page: agents tell whole paths, from the top of the disk. */
export type Short = (path: string) => string;

/** Paths from the folder a task works in: "/workspace/api/src/a.ts" is "src/a.ts" in "/workspace/api". */
export function shorten(root: string): Short {
  const at = root.replace(/\/+$/, "");
  // A folder in someone's home is told as "~/code/api", and its files with the home's own path.
  const home = at.startsWith("~/") ? new RegExp(`^/(?:home|Users)/[^/]+/${at.slice(2).replace(/[.*+?^${}()|[\]\\]/g, "\\$&")}/`) : null;
  return (path) => {
    if (at && path.startsWith(`${at}/`)) return path.slice(at.length + 1);
    if (home?.test(path)) return path.replace(home, "");
    return path.startsWith("/workspace/") ? path.slice("/workspace/".length) : path;
  };
}

const wentAway = (file: Changed) => (file.gone ? { path: file.path, text: file.diffs.at(-1)!.oldText ?? "" } : null);
/** Files made by these items and written once or more since: what each held at first. */
const cameNew = (file: Changed) => (file.diffs[0] && file.diffs[0].oldText === null && !wentAway(file) ? { path: file.path, text: file.diffs[0].newText } : null);

/** A file that went and the same one that came elsewhere, as one that moved, with what else changed in it. */
export function withMoves(files: Changed[]): Changed[] {
  const gone = files.flatMap((file) => wentAway(file) ?? []);
  const came = files.flatMap((file) => cameNew(file) ?? []);
  if (gone.length === 0 || came.length === 0) return files;
  const pairs = movedPairs(gone, came);
  if (pairs.size === 0) return files;
  const froms = new Map([...pairs].map(([from, to]) => [to, from]));
  const by = new Map(files.map((file) => [file.path, file]));
  return files.flatMap((file) => {
    if (pairs.has(file.path)) return [];
    const from = froms.get(file.path);
    if (from === undefined) return [file];
    const old = by.get(from)!;
    const moved: Diff = { path: file.path, oldText: old.diffs.at(-1)!.oldText, newText: file.diffs[0]!.newText };
    const diffs = [...old.diffs.slice(0, -1), ...(moved.oldText === moved.newText ? [] : [moved]), ...file.diffs.slice(1)];
    const lines = diffs.map(countLines);
    return [{ path: file.path, from, diffs, added: lines.reduce((n, l) => n + l.added, 0), removed: lines.reduce((n, l) => n + l.removed, 0) }];
  });
}

/** The files `items` changed, by the names the page has for them. Worked out once for each state of a list: the
 * page asks again a few times a second, and pairing reads every line. */
const lists = new WeakMap<Diff, Map<string, Changed[]>>();
export const filesOf = (items: Item[], name?: Short): Changed[] => namedFiles(changedFiles(items), name);
export function namedFiles(files: Changed[], name: Short = (path) => path): Changed[] {
  const first = files.find((file) => file.diffs[0])?.diffs[0];
  // Only names, no lines: nothing to pair, nothing worth keeping.
  if (!first) return files.map((file) => ({ ...file, path: name(file.path) }));
  const mark = `${files.length} ${files.reduce((n, f) => n + f.diffs.length, 0)} ${files.reduce((n, f) => n + f.added, 0)} ${files.reduce((n, f) => n + f.removed, 0)} ${name(files[0]!.path)}`;
  const known = lists.get(first) ?? new Map<string, Changed[]>();
  const out = known.get(mark) ?? withMoves(files.map((file) => ({ ...file, path: name(file.path) })));
  // A list that grows leaves its earlier states behind; a step's, an answer's and the task's own may start alike.
  known.delete(mark);
  known.set(mark, out);
  if (known.size > 4) known.delete(known.keys().next().value!);
  lists.set(first, known);
  return out;
}

/** Teumi before 0.1.22 tells the first 20 files that a command changed, and names 8 and counts the rest in its output.
 * From 0.1.22 it names them all at the end of the step (up to 2,000, and counts the rest), and those are in the list. */
const REST = /(?:^|\n)files changed by this command:\n[\s\S]*\n\.\.\. (\d+) more files changed(?=\n|$)/;
export const unlistedOf = (items: Item[]): number =>
  items.reduce((n, item) => {
    if (item.named) return n + item.named.more;
    const rest = isWork(item) && commandOf(item) ? REST.exec(item.result || item.output || "") : null;
    return n + (rest ? Math.max(0, 8 + Number(rest[1]) - (item.diffs ?? []).length) : 0);
  }, 0);

/** What a step with no words of its own did: "Changed 118 files". */
function didLine(step: Pick<WorkStep, "changed" | "ran" | "helpers" | "used" | "now">): string {
  if (step.changed.length > 0) return `Changed ${plural(step.changed.length, "file")}`;
  if (WRITES.has(step.now?.toolKind ?? "")) return "Changing a file";
  if (step.ran.length === 1) return clip(`Ran ${step.ran[0]!.command}`, NAME_MAX);
  if (step.ran.length > 1) return `Ran ${plural(step.ran.length, "command")}`;
  if (step.helpers.length > 0) return `Started ${plural(step.helpers.length, "helper")}`;
  if (step.used.length > 0) return `Used ${plural(step.used.length, "tool")}`;
  return "Looked around";
}

/** The steps of one turn, from its items. `running`: the turn goes on. */
export function turnSteps(items: Item[], running: boolean, name: Short = (path) => path): WorkStep[] {
  const plan = (items.filter((item) => item.kind === "plan").at(-1)?.plan ?? []).map(point);
  const planned = new Map(plan.map((p) => [p.text, p]));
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
      const text = point({ text: item.point, status: "pending" }).text;
      let draft = byPoint.get(text);
      if (!draft) {
        draft = { id: `step:${text}`, name: text, from: "plan", why: clip(said, WHY_MAX), items: [], thought: [], status: planned.get(text)?.status ?? "completed" };
        byPoint.set(text, draft);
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
  for (const p of plan) {
    const id = `step:${p.text}`;
    const draft = byPoint.get(p.text) ?? { id, name: p.text, from: "plan" as const, why: "", items: [], thought: [] };
    if (!order.some((d) => d.id === id)) order.push({ ...draft, status: p.status, blocked: p.blocked });
  }
  const working = running ? (order.find((d) => d.status === "in_progress") ?? order.filter((d) => d.items.length > 0).at(-1)) : undefined;
  const ended = [...order].reverse().find((d) => d.items.length > 0);
  return order.map((draft) => {
    const over = run?.status === "error" ? "failed" : run?.status === "stopped" ? "stopped" : null;
    const state: StepState =
      draft === working ? "working"
      : draft.blocked ? "stopped"
      : draft.status === "pending" && draft.items.length === 0 ? "next"
      : draft.status === "completed" ? "done"
      : over && (draft.status === "in_progress" || (draft.status === undefined && draft === ended)) ? over
      : draft.status === "in_progress" ? "stopped"
      : "done";
    return finish(draft, state, name);
  });
}

/** A question and the steps that answered it; `id` is the question's key ("start" without one). */
export type WorkTurn = { id: string; words: string; steps: WorkStep[] };

/** The turns of a task that did something. */
export function workTurns(items: Item[], running: boolean, name?: Short): WorkTurn[] {
  const turns: Item[][] = [];
  for (const item of items) {
    if (starts(item) || turns.length === 0) turns.push([]);
    turns.at(-1)!.push(item);
  }
  return turns
    .map((turn, at) => ({ id: starts(turn[0]!) ? turn[0]!.key : "start", words: starts(turn[0]!) ? plain(turn[0]!.text ?? "") : "", steps: turnSteps(turn, running && at === turns.length - 1, name) }))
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
  ...(file.from ? { from: file.from } : {}),
  hunks: file.diffs.flatMap(cachedHunks),
  ...(wentAway(file) ? { deleted: true } : {}),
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
