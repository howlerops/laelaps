// UI mods (UX-005, docs/ux/standard.md §11.4): `mods/<slot>/<name>.js` in the UI folder, on the
// local hosts only (`sm ui` in a terminal, the desktop window).
//
// A mod is an ES module whose default export is a function. The app calls it with a read-only
// snapshot (plain data: a session, a machine, the time) and draws what it returns (plain data: a
// text and a tone, buttons that send a prompt or run a palette command) with its own components.
// A mod never sees the app's objects or produces markup.
//
// Each mod runs in a QuickJS runtime of its own, in Rust (ui/ext/sm-mods over
// crates/mod-sandbox): no host bindings (no fetch, files, process, timers, nsh or the app's
// globals), 16 MiB of memory, 50 ms per call. A mod that fails to load, throws, runs too long or
// returns something that is not the slot's shape is turned off with a toast naming it, until its
// file changes or the person turns it on again in Settings.
//
// Where mods never run: the web page and the phones (nsh.json links sm-mods on macOS, Linux and
// Windows only; elsewhere `sm-mods` is config/mods-off.ts), safe mode, and a host without the UI
// folder. The hub's profile never carries mods.

import { signal, Storage } from "nsh";
import { Mods } from "sm-mods";
import { toast } from "../components";
import type { Machine, ThreadRow } from "../hub";
import { type Status, threadStatus } from "../status";
import { assembleMods, localHost, type ModFile, type ModSlot, type ModsBundle, watchMods } from "./folder";

export { MOD_SLOTS, type ModSlot } from "./folder";

// ---- state the screens read ----------------------------------------------------------------------

/** "on": loaded and called; "off": the person turned it off (Settings); "failed": it did not load,
 * threw, ran too long or returned the wrong shape; "refused": its manifest asks for what mods
 * cannot be given yet. */
export type ModStatus = "on" | "off" | "failed" | "refused";
export type ModInfo = { id: string; slot: ModSlot; name: string; status: ModStatus; problem?: string };

/** The mods in the folder, in slot and name order. Empty where mods do not run. */
export const mods = signal<ModInfo[]>([]);

/** The time mods are given, ticking once a second while any mod is on (for timers). */
export const modClock = signal(Date.now());

/** Whether mods can run on this host: a local host with the sandbox linked. */
export const modsRunHere = () => localHost() && Mods.available();

// ---- loading ------------------------------------------------------------------------------------

const OFF_KEY = "sm.mods.off";
/** The ids the person turned off (Settings › Your UI), kept on this computer. */
let off = new Set<string>();
/** What each mod's sandbox was loaded from, to load it again only when its file changes. */
const loaded = new Map<string, string>();
let files = new Map<string, ModFile>();
let stopWatch: (() => void) | null = null;
let ticker: ReturnType<typeof setInterval> | null = null;
/** Mods that failed in this render pass, before the list says so: not called again meanwhile. */
const failing = new Set<string>();

const idOf = (slot: string, name: string) => `${slot}/${name}`;
const messageOf = (error: unknown) => (error instanceof Error ? error.message : String(error));
const isObject = (v: unknown): v is Record<string, unknown> => !!v && typeof v === "object" && !Array.isArray(v);

/** What is wrong with a mod's manifest (`mods/<slot>/<name>.json`), or null. For now no permission
 * can be granted: a mod that asks for one is not loaded. */
export function manifestProblem(manifest: unknown): string | null {
  if (manifest === undefined) return null;
  if (!isObject(manifest)) return "its manifest must be an object, {\"permissions\": []}";
  for (const key of Object.keys(manifest)) if (key !== "permissions" && key !== "$schema") return `its manifest has no key "${key}"`;
  const asked = manifest.permissions;
  if (asked === undefined) return null;
  if (!Array.isArray(asked)) return "its manifest's permissions must be a list";
  if (asked.length > 0) return `it asks for ${asked.map(String).join(", ")}; mods cannot be given permissions yet`;
  return null;
}

function unload(id: string): void {
  failing.delete(id);
  if (!loaded.has(id)) return;
  loaded.delete(id);
  try {
    Mods.unload(id);
  } catch {
    // nothing to free
  }
}

/** Loads one mod; its status. */
function start(file: ModFile, id: string): ModInfo {
  const base = { id, slot: file.slot, name: file.name };
  const refused = manifestProblem(file.manifest);
  if (refused) {
    unload(id);
    return { ...base, status: "refused", problem: refused };
  }
  if (off.has(id)) {
    unload(id);
    return { ...base, status: "off" };
  }
  if (loaded.get(id) === file.source) return { ...base, status: "on" };
  try {
    Mods.load(id, file.source);
    loaded.set(id, file.source);
    failing.delete(id);
    return { ...base, status: "on" };
  } catch (error) {
    unload(id);
    return { ...base, status: "failed", problem: `did not load: ${messageOf(error)}` };
  }
}

function tick(): void {
  const any = mods().some((m) => m.status === "on");
  if (any && !ticker) {
    modClock.set(Date.now());
    ticker = setInterval(() => modClock.set(Date.now()), 1000);
  } else if (!any && ticker) {
    clearInterval(ticker);
    ticker = null;
  }
}

/** Applies what `mods/` holds now: loads new and changed mods, unloads the ones that went. A mod
 * that failed stays off until its file changes. */
export function applyMods(bundle: ModsBundle | null): void {
  for (const problem of bundle?.problems ?? []) toast(`Skipped ${problem}`);
  const before = new Map(mods().map((m) => [m.id, m]));
  const previous = files;
  files = new Map((bundle?.mods ?? []).map((f) => [idOf(f.slot, f.name), f]));
  for (const id of [...loaded.keys()]) if (!files.has(id) || files.get(id)!.source !== loaded.get(id)) unload(id);
  const next: ModInfo[] = [];
  for (const [id, file] of files) {
    const was = before.get(id);
    const same = previous.get(id)?.source === file.source && JSON.stringify(previous.get(id)?.manifest) === JSON.stringify(file.manifest);
    if (was && same && (was.status === "failed" || was.status === "refused")) {
      next.push(was);
      continue;
    }
    const info = start(file, id);
    if ((info.status === "failed" || info.status === "refused") && info.problem) toast(`Mod ${id} is off: ${info.problem}`);
    next.push(info);
  }
  next.sort((a, b) => a.id.localeCompare(b.id));
  mods.set(next);
  tick();
}

async function readOff(): Promise<void> {
  try {
    const list = JSON.parse((await Storage.getItem(OFF_KEY)) ?? "[]");
    off = new Set(Array.isArray(list) ? list.filter((x): x is string => typeof x === "string") : []);
  } catch {
    off = new Set();
  }
}

/** Starts loading mods from the UI folder at `dir` and polling it (1.5 s), unless mods cannot run
 * here. */
export async function startMods(dir: string): Promise<void> {
  stopMods();
  if (!modsRunHere()) return;
  await readOff();
  const bundle = await assembleMods(dir);
  applyMods(bundle);
  stopWatch = watchMods(dir, bundle?.stamp ?? null, (next) => applyMods(next));
}

/** No mods: safe mode, the folder went away. */
export function stopMods(): void {
  stopWatch?.();
  stopWatch = null;
  for (const id of [...loaded.keys()]) unload(id);
  files = new Map();
  if (mods().length > 0) mods.set([]);
  tick();
}

/** Settings' switch: turns a mod on (loading it again, also after it failed) or off. Kept on this
 * computer. */
export async function setModOn(id: string, on: boolean): Promise<void> {
  if (on) off.delete(id);
  else off.add(id);
  try {
    await Storage.setItem(OFF_KEY, JSON.stringify([...off].sort()));
  } catch {
    // kept while the app runs
  }
  const file = files.get(id);
  if (!file) return;
  if (on) unload(id);
  const info = start(file, id);
  if (info.status === "failed" && info.problem) toast(`Mod ${id} is off: ${info.problem}`);
  mods.set(mods().map((m) => (m.id === id ? info : m)));
  tick();
}

// ---- calling ------------------------------------------------------------------------------------

/** Turns a mod off after a failure, with a toast naming it. Later than the render that found it, so
 * no render writes the list it reads. */
export function failMod(id: string, why: string): void {
  if (failing.has(id)) return;
  failing.add(id);
  setTimeout(() => {
    const info = mods().find((m) => m.id === id);
    if (!info || info.status !== "on") return;
    unload(id);
    mods.set(mods().map((m) => (m.id === id ? { ...m, status: "failed", problem: why } : m)));
    toast(`Mod ${id} is off: ${why}`);
    tick();
  }, 0);
}

/** The mods that are on in `slot`. */
export const modsIn = (slot: ModSlot) => mods().filter((m) => m.slot === slot && m.status === "on");

// ---- what mods are given ------------------------------------------------------------------------

/** A session as a mod sees it. Times are milliseconds since 1970; `startedAt` is when the session
 * entered its current status, as far as the app has seen. */
export type SessionSnapshot = {
  id: string;
  title: string;
  status: Status;
  machine: string;
  startedAt: number | null;
  lastEventAt: number | null;
};
export type MachineSnapshot = { id: string; name: string; presence: "online" | "asleep" | "offline" };

/** When each session entered the status it has now (the hub's time of the change when the app
 * first saw it, else the time the app saw it). */
const since = new Map<string, { status: Status; at: number }>();

export function sessionSnapshot(thread: ThreadRow, now = Date.now()): SessionSnapshot {
  const status = threadStatus(thread);
  const last = thread.updated_at ? Date.parse(thread.updated_at) : NaN;
  let seen = since.get(thread.thread_id);
  if (!seen || seen.status !== status) {
    seen = { status, at: Number.isNaN(last) ? now : Math.min(last, now) };
    since.set(thread.thread_id, seen);
  }
  return {
    id: thread.thread_id,
    title: thread.title || thread.thread_id,
    status,
    machine: thread.machine_id,
    startedAt: seen.at,
    lastEventAt: Number.isNaN(last) ? null : last,
  };
}

export function machineSnapshot(machine: Machine | undefined, id = ""): MachineSnapshot {
  const state = machine?.presence?.state;
  return {
    id: machine?.machine_id ?? id,
    name: machine?.name ?? id,
    presence: state === "online" ? "online" : state === "asleep" ? "asleep" : "offline",
  };
}

// ---- what mods return, by slot --------------------------------------------------------------------

export const TONES = ["muted", "attention", "working", "danger"] as const;
export type Tone = (typeof TONES)[number];
export type ModText = { text: string; tone: Tone };
export type ModAction = { label: string; action: { prompt: string } | { command: string } };
export type ModSection = { title: string; rows: ModText[] };

class Shape extends Error {}
const wrong = (message: string): never => {
  throw new Shape(message);
};
const clean = (text: string) => text.replace(/[\u0000-\u001f\u007f]+/g, " ").trim();

/** A string, or `{text, tone}`; null for null, undefined or "". */
export function textOf(value: unknown, max: number, what = "text"): ModText | null {
  if (value === null || value === undefined || value === "") return null;
  let text: unknown = value;
  let tone: unknown = "muted";
  if (isObject(value)) {
    for (const key of Object.keys(value)) if (key !== "text" && key !== "tone") wrong(`${what} has no key "${key}"`);
    text = value.text;
    tone = value.tone ?? "muted";
  }
  if (typeof text !== "string") return wrong(`${what} must be a string or {text, tone}`);
  if (!(TONES as readonly string[]).includes(tone as string)) wrong(`${what}'s tone must be one of ${TONES.join(", ")}`);
  const shown = clean(text);
  if (!shown) return null;
  if (shown.length > max) wrong(`${what} is ${shown.length} characters; at most ${max}`);
  return { text: shown, tone: tone as Tone };
}

const COMMAND_ID = /^[a-z0-9][a-z0-9:._-]{0,127}$/;

/** A list of `{label, action: {prompt} | {command}}`; [] for null or undefined. */
export function actionsOf(value: unknown, most: number, labelMax: number): ModAction[] {
  if (value === null || value === undefined) return [];
  if (!Array.isArray(value)) return wrong("must return a list of {label, action}");
  if (value.length > most) wrong(`returned ${value.length} entries; at most ${most}`);
  return value.map((entry) => {
    if (!isObject(entry)) return wrong("each entry must be {label, action}");
    for (const key of Object.keys(entry)) if (key !== "label" && key !== "action") wrong(`an entry has no key "${key}"`);
    const label = typeof entry.label === "string" ? clean(entry.label) : "";
    if (!label || label.length > labelMax) wrong(`each label must be 1 to ${labelMax} characters`);
    const action = entry.action;
    if (isObject(action) && Object.keys(action).length === 1 && typeof action.prompt === "string" && action.prompt.trim() && action.prompt.length <= 4000) {
      return { label, action: { prompt: action.prompt } };
    }
    if (isObject(action) && Object.keys(action).length === 1 && typeof action.command === "string" && COMMAND_ID.test(action.command)) {
      return { label, action: { command: action.command } };
    }
    return wrong(`"${label}": action must be {prompt: "…"} or {command: "<palette command id>"}`);
  });
}

/** `{title, rows}` for a home section; null for null or undefined. */
export function sectionOf(value: unknown): ModSection | null {
  if (value === null || value === undefined) return null;
  if (!isObject(value)) return wrong("must return {title, rows}");
  for (const key of Object.keys(value)) if (key !== "title" && key !== "rows") wrong(`the section has no key "${key}"`);
  const title = typeof value.title === "string" ? clean(value.title) : "";
  if (!title || title.length > 40) wrong("the title must be 1 to 40 characters");
  if (!Array.isArray(value.rows) || value.rows.length > 10) wrong("rows must be a list of at most 10");
  const rows = (value.rows as unknown[]).map((row) => textOf(row, 80, "a row")).filter((row): row is ModText => !!row);
  return { title, rows };
}

/** What one mod shows in a slot, checked; undefined when it failed (it is then turned off). */
export function render<T>(info: ModInfo, input: unknown, shape: (value: unknown) => T): T | undefined {
  if (info.status !== "on" || failing.has(info.id)) return undefined;
  let value: unknown;
  try {
    value = JSON.parse(Mods.call(info.id, JSON.stringify(input)));
  } catch (error) {
    failMod(info.id, messageOf(error));
    return undefined;
  }
  try {
    return shape(value);
  } catch (error) {
    if (!(error instanceof Shape)) throw error;
    failMod(info.id, `returned the wrong shape: ${error.message}`);
    return undefined;
  }
}

// ---- running a palette command from a mod ----------------------------------------------------------

/** Set by the signed-in shell: runs a palette command by id; false when there is none. */
let palette: ((id: string) => boolean) | null = null;
export function setPaletteRunner(run: ((id: string) => boolean) | null): void {
  palette = run;
}
/** Runs a palette command for a mod. Sign out and other mods' commands are not a mod's to run. */
export function runPaletteCommand(id: string): boolean {
  if (id === "signout" || id.startsWith("mod:") || !palette) return false;
  return palette(id);
}
