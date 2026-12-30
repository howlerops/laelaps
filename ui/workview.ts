// What is open in a task's steps and files (docs/ux/steps.md): one state for the side panel, the page a
// phone and a narrow window open instead, and the lines in the conversation. The rules that cut the work
// into steps are worksteps.ts; nothing here draws.

import { cleanup, computed, effect, keymap, signal, untracked } from "nsh";
import type { Changed, Item } from "./transcript";
import { type FileGroups, fileGroups, filesOf, namedFiles, shorten, unlistedOf, type WorkStep, workTurns, type WorkTurn } from "./worksteps";

/** The counts change at most this often while an agent works. */
const EVERY_MS = 250;
/** So many rows of a group before "N more". */
export const PART = 40;

/** Only some of the files: one step's, or one answer's. */
export type Only = { key: string; label: string; files: Changed[]; unlisted: number };
export type StepAt = { turn: WorkTurn; step: WorkStep; /** Its place, from one. */ n: number };

export type WorkView = ReturnType<typeof workView>;

export function workView(source: { items: () => Item[]; running: () => boolean; /** The folder it works in: files are named from there. */ root: () => string; /** There is a panel beside the conversation. */ beside: () => boolean }) {
  // ---- what happened, a few times a second ------------------------------------------------------
  const shown = signal<{ items: Item[]; running: boolean }>({ items: [], running: false });
  let last = 0;
  let timer: ReturnType<typeof setTimeout> | undefined;
  const take = () => {
    timer = undefined;
    last = Date.now();
    shown.set(untracked(() => ({ items: source.items(), running: source.running() })));
  };
  effect(() => {
    source.items();
    source.running();
    if (timer !== undefined) return;
    const wait = last + EVERY_MS - Date.now();
    if (wait <= 0) take();
    else timer = setTimeout(take, wait);
  });
  cleanup(() => clearTimeout(timer));

  /** Sorting reads every line, so a list that did not change is not sorted again. */
  const sorted = new Map<string, { mark: string; groups: FileGroups }>();
  const groupsOf = (key: string, files: Changed[]): FileGroups => {
    const mark = [files.length, files.reduce((n, file) => n + file.diffs.length, 0), files.reduce((n, file) => n + file.added, 0), files.reduce((n, file) => n + file.removed, 0)].join();
    const known = sorted.get(key);
    if (known?.mark === mark) return known.groups;
    const groups = fileGroups(files);
    sorted.set(key, { mark, groups });
    return groups;
  };

  const short = computed(() => shorten(source.root()));
  const turns = computed(() => workTurns(shown().items, shown().running, short()));
  /** The newest answer's steps; the earlier ones are a row each above them. */
  const now = computed<WorkTurn>(() => turns().at(-1) ?? { id: "", words: "", steps: [] });
  const files = computed(() => filesOf(shown().items, short()));
  const all = computed(() => groupsOf("all", files()));
  const unlisted = computed(() => unlistedOf(shown().items));
  const running = () => shown().running;
  const any = () => turns().length > 0;

  // ---- what is open -----------------------------------------------------------------------------
  const tab = signal<"steps" | "files">("steps");
  /** The page that stands in for the panel where there is no room for one. */
  const page = signal(false);
  const path = signal<string | null>(null);
  const only = signal<{ turn: string; step?: string } | null>(null);
  const find = signal("");
  /** The whole change of the open file, not only what is its own. */
  const whole = signal(false);
  const opened = signal<Record<string, boolean>>({});
  const isOpen = (id: string, before = false) => opened()[id] ?? before;
  const toggle = (id: string, before = false) => opened.set({ ...untracked(opened), [id]: !untracked(() => isOpen(id, before)) });
  const setOpen = (id: string) => opened.set({ ...untracked(opened), [id]: true });
  const idOf = (turn: WorkTurn, step: WorkStep) => `${turn.id}/${step.id}`;
  /** Open by itself while it works, and when it ended the run. */
  const stepOpen = (turn: WorkTurn, step: WorkStep) => isOpen(idOf(turn, step), step.state === "working" || step.state === "failed");

  const picked = computed<Only | null>(() => {
    const at = only();
    const turn = at ? turns().find((t) => t.id === at.turn) : undefined;
    if (!at || !turn) return null;
    const n = turn.steps.findIndex((step) => step.id === at.step);
    if (n >= 0) return { key: idOf(turn, turn.steps[n]!), label: `Step ${n + 1}: ${turn.steps[n]!.name}`, files: turn.steps[n]!.changed, unlisted: turn.steps[n]!.unlisted };
    if (at.step) return null;
    return { key: `turn:${turn.id}`, label: `After "${turn.words}"`, files: filesOf(turn.steps.flatMap((step) => step.items), short()), unlisted: turn.steps.reduce((sum, step) => sum + step.unlisted, 0) };
  });
  /** The files listed now. */
  const listed = computed(() => (picked() ? groupsOf(picked()!.key, picked()!.files) : all()));
  const file = computed(() => (path() === null ? null : (files().find((f) => f.path === path()) ?? null)));
  /** The steps that changed a file: the newest answer's by number, the earlier ones by their question. */
  const touched = (which: string): StepAt[] =>
    turns().flatMap((turn) => turn.steps.flatMap((step, i) => (step.changed.some((f) => f.path === which) ? [{ turn, step, n: i + 1 }] : [])));

  // ---- the ways in and out ----------------------------------------------------------------------
  /** Puts the keys on a row; the component that draws the rows sets it. */
  let focusRow: (id: string) => void = () => {};
  const show = () => {
    if (!untracked(source.beside)) page.set(true);
  };
  const showFiles = (which: { turn: string; step?: string } | null = null) => {
    only.set(which);
    find.set("");
    path.set(null);
    tab.set("files");
    show();
  };
  const showStep = (turn: WorkTurn, step: WorkStep) => {
    if (turn.id !== untracked(now).id) setOpen(`turn:${turn.id}`);
    setOpen(idOf(turn, step));
    only.set(null);
    path.set(null);
    tab.set("steps");
    show();
    setTimeout(() => focusRow(idOf(turn, step)), 0);
  };
  const openFile = (which: string) => {
    whole.set(false);
    path.set(which);
    show();
  };
  const openPage = () => {
    path.set(null);
    show();
  };
  /** One level back. False: there is nothing left to go back from. */
  const back = (): boolean =>
    untracked(() => {
      if (path() !== null) path.set(null);
      else if (find()) find.set("");
      else if (only() !== null) {
        only.set(null);
        tab.set("steps");
      } else if (page()) page.set(false);
      else return false;
      return true;
    });
  // Escape goes back one level while there is one, whatever has the keys.
  const inside = computed(() => path() !== null || page() || only() !== null);
  effect(() => (inside() ? keymap.bind("escape", () => void back(), { when: "always" }) : undefined));
  const close = () => {
    path.set(null);
    page.set(false);
  };

  // ---- the conversation's lines -----------------------------------------------------------------
  const lines = computed(() => {
    const known = new Set<string>();
    const after = new Map<string, StepAt[]>();
    for (const turn of turns())
      turn.steps.forEach((step, i) => {
        for (const item of [...step.items, ...step.thought]) known.add(item.id);
        const end = step.items.at(-1);
        if (end && step.state !== "working") after.set(end.id, [...(after.get(end.id) ?? []), { turn, step, n: i + 1 }]);
      });
    return { known, after };
  });
  /** The steps that ended in these items, or null when they are of no step (a thought before an answer). */
  const linesOf = (items: Item[]): StepAt[] | null =>
    items.some((item) => lines().known.has(item.id)) ? items.flatMap((item) => lines().after.get(item.id) ?? []) : items.some((item) => item.kind !== "reasoning") ? [] : null;

  return {
    short: (path: string) => short()(path),
    /** An answer's files as the lists have them: named from the task's folder, a moved one once. */
    named: (list: Changed[]) => namedFiles(list, short()),
    turns, now, files, unlisted, all, running, any, groupsOf,
    tab, page, path, find, whole, picked, listed, file, touched,
    isOpen, toggle, stepOpen, idOf,
    showFiles, showStep, openFile, openPage, back, close,
    linesOf,
    onFocusRow: (run: (id: string) => void) => (focusRow = run),
    pickTab: (id: "steps" | "files") => {
      only.set(null);
      find.set("");
      tab.set(id);
    },
    showAll: () => only.set(null),
  };
}
