// The person's UI profile (docs/ux/standard.md §11, client-api.md §5.17), loaded and applied.
//
// Where it comes from:
//   - safe mode (`?safe` on the web address, `LAELAPS_UI_SAFE=1` from `laelaps ui --safe`): nowhere. The
//     built-in theme, layout and keys, and a banner that offers a reset.
//   - local hosts (terminal, desktop) with a UI folder (./folder.ts): the folder, polled for changes.
//     It wins over the hub's copy, which `laelaps ui push` makes from the same folder.
//   - everywhere else (and local hosts without a folder): the hub's copy, `GET /v1/ui/profile` with
//     `If-None-Match`, after sign-in, when the app comes back to the front, and every 5 minutes
//     while it is in front. The last good one (and its ETag) is kept in storage and applied at the
//     next launch before the network answers.
//
// How it applies: layer by layer (settings, theme, layout, keys, commands), each checked here for
// its shape first (the hub checked it fully; a folder has had only `sm ui check`, if that). A layer
// that fails is skipped with a toast naming it, and the others still apply: a bad part never blanks
// the app. A theme nsh cannot read keeps the theme shown (setTheme's TypeError); one whose focus
// ring or text would not show on its surfaces is refused here too.
//
// Appearance and view chosen in the app (Settings, the palette) win over the profile's until a new
// version of the profile arrives that names them: the choice is stored with the profile version it
// was made over. The view goes into the hub's copy too, so that it is the same on every device.

import { announce, effect, platform, signal, Storage, token, untracked, UrlScheme } from "nsh";
import { toast } from "../components";
import { ApiError, hub, newId, request, session } from "../hub";
import { enqueue, flushOutbox } from "../outbox";
import { route, threads, titleOf } from "../store";
import { type Appearance, type CommandId, defaultSettings, type Detail, type HomeGroupId, type Keys, type Layout, type RowField, type SessionMetaField, type Settings, type SidebarSectionId } from "./defaults";
import { assemble, type Bundle, findFolder, localHost, watchFolder } from "./folder";
import { startMods, stopMods } from "./mods";
import { applyKeys, applyLayout, applySettings, applyTheme, ownCommands, type ThemeOverrides, settings } from "./ui";

// ---- state the screens read --------------------------------------------------------------------

/** What is applied: from the hub (its version and time) or the local folder; null: the defaults. */
export type ProfileInfo = { source: "hub"; version: number; updatedAt: number; etag: string } | { source: "folder"; path: string; etag: string };
export const profileInfo = signal<ProfileInfo | null>(null);

/** A palette entry from the profile's `commands`. */
/** `run.sm` holds the arguments of `{"sm": [...]}` and of `{"laelaps": [...]}` alike (`as` says which
 * name the file used); both run the `sm` binary. */
export type UserCommand = { id: string; title: string; run: { sm: string[]; as?: "sm" | "laelaps" } | { prompt: string; session?: string } };
export const userCommands = signal<UserCommand[]>([]);

/** Started with the profile off (`?safe`, `LAELAPS_UI_SAFE=1`). */
export const safeMode = signal(false);

// ---- shapes ------------------------------------------------------------------------------------

type Json = Record<string, unknown>;
const isObject = (v: unknown): v is Json => !!v && typeof v === "object" && !Array.isArray(v);
const NAME = /^[a-z0-9][a-z0-9-]{0,39}$/;
const COMMAND = /^[a-z0-9][a-z0-9-]{0,63}$/;
const CHORD = "((mod|ctrl|alt|shift|meta)\\+){0,4}([a-z0-9]|f[1-9]|f1[0-2]|enter|escape|tab|space|backspace|delete|up|down|left|right|home|end|pageup|pagedown|[\\[\\]\\\\;',./`=-])";
const KEYSTROKE = new RegExp(`^${CHORD}( ${CHORD})?$`);
const KEY_IDS = [
  "palette", "search", "session.new", "session.approve", "session.deny", "session.interrupt", "session.next", "session.prev",
  "needs-you.next", "needs-you.prev", "sidebar.toggle", "pane.toggle", "theme.toggle", "settings", "help", "sign-out",
];
const SECTION_IDS = ["needs-you", "machines", "sessions", "pinned", "tasks", "flows"];
const DRAWN_SECTIONS: SidebarSectionId[] = ["needs-you", "machines"];
const HOME_GROUPS: HomeGroupId[] = ["needs_you", "working", "idle", "done", "failed", "machines"];
const ROW_FIELDS: RowField[] = ["status", "tile", "title", "subtitle", "machine", "age", "pill", "branch", "path", "agent"];
const META: SessionMetaField[] = ["path", "machine", "agent"];

class Problem extends Error {}
const fail = (message: string): never => {
  throw new Problem(message);
};
const oneOf = <T extends string>(value: unknown, options: readonly T[], what: string): T =>
  typeof value === "string" && (options as readonly string[]).includes(value) ? (value as T) : fail(`${what} must be one of ${options.join(", ")}`);
const intIn = (value: unknown, min: number, max: number, what: string): number =>
  typeof value === "number" && Number.isInteger(value) && value >= min && value <= max ? value : fail(`${what} must be a whole number from ${min} to ${max}`);
const keysOnly = (object: Json, allowed: string[], what: string) => {
  for (const key of Object.keys(object)) if (key !== "$schema" && !allowed.includes(key)) fail(`${what} has no key "${key}"`);
};
const objectOf = (value: unknown, what: string): Json => (isObject(value) ? value : fail(`${what} must be an object`));

/** settings.json over the defaults. */
export function settingsOf(raw: unknown): Settings {
  if (raw === undefined) return defaultSettings;
  const s = objectOf(raw, "settings");
  keysOnly(s, Object.keys(defaultSettings), "settings");
  const out: Settings = { ...defaultSettings };
  if (s.appearance !== undefined) out.appearance = oneOf(s.appearance, ["system", "dark", "light"] as const, "settings.appearance");
  if (s.theme !== undefined) out.theme = typeof s.theme === "string" && NAME.test(s.theme) ? s.theme : fail("settings.theme must be a name");
  if (s.layout !== undefined) out.layout = typeof s.layout === "string" && NAME.test(s.layout) ? s.layout : fail("settings.layout must be a name");
  if (s.density !== undefined) out.density = oneOf(s.density, ["compact", "comfortable"] as const, "settings.density");
  if (s.fontScale !== undefined) {
    out.fontScale = typeof s.fontScale === "number" && s.fontScale >= 0.75 && s.fontScale <= 1.5 ? s.fontScale : fail("settings.fontScale must be a number from 0.75 to 1.5");
  }
  if (s.sounds !== undefined) out.sounds = typeof s.sounds === "boolean" ? s.sounds : fail("settings.sounds must be true or false");
  if (s.times !== undefined) out.times = oneOf(s.times, ["relative", "absolute"] as const, "settings.times");
  if (s.view !== undefined) out.view = oneOf(s.view, ["full", "focused"] as const, "settings.view");
  return out;
}

const rowOf = (value: unknown, what: string): RowField[] => {
  if (!Array.isArray(value) || value.length > 12) fail(`${what} must be a list of at most 12 fields`);
  const list = (value as unknown[]).map((f) => oneOf(f, ROW_FIELDS, `${what} entries`));
  if (new Set(list).size !== list.length) fail(`${what} lists a field twice`);
  return list;
};

/** A layout file: checked, then cut to what the app draws (sections it has no screen for yet are
 * skipped). Needs you must stay listed and visible (§11.5). */
export function layoutOf(raw: unknown): Partial<Layout> {
  const l = objectOf(raw, "the layout");
  keysOnly(l, ["sidebar", "home", "session", "machine", "wideFrom", "panes"], "the layout");
  const out: Partial<Layout> = {};
  if (l.sidebar !== undefined) {
    const s = objectOf(l.sidebar, "sidebar");
    keysOnly(s, ["width", "minWidth", "maxWidth", "sections", "row"], "sidebar");
    const sidebar: Partial<Layout["sidebar"]> = {};
    for (const key of ["width", "minWidth", "maxWidth"] as const) if (s[key] !== undefined) sidebar[key] = intIn(s[key], 160, 600, `sidebar.${key}`);
    if (s.row !== undefined) sidebar.row = rowOf(s.row, "sidebar.row");
    if (s.sections !== undefined) {
      if (!Array.isArray(s.sections)) fail("sidebar.sections must be a list");
      const sections = (s.sections as unknown[]).map((e) => {
        const entry = objectOf(e, "a sidebar section");
        return { id: oneOf(entry.id, SECTION_IDS, "a sidebar section's id"), visible: entry.visible !== false };
      });
      if (!sections.some((e) => e.id === "needs-you" && e.visible)) fail("sidebar.sections must list what waits for you, visible");
      // Sections not listed are hidden, as the schema says.
      sidebar.sections = sections.filter((e): e is { id: SidebarSectionId; visible: boolean } => (DRAWN_SECTIONS as string[]).includes(e.id));
    }
    out.sidebar = sidebar as Layout["sidebar"];
  }
  if (l.home !== undefined) {
    const h = objectOf(l.home, "home");
    keysOnly(h, ["groups", "row"], "home");
    const home: Partial<Layout["home"]> = {};
    if (h.row !== undefined) home.row = rowOf(h.row, "home.row");
    if (h.groups !== undefined) {
      if (!Array.isArray(h.groups)) fail("home.groups must be a list");
      home.groups = (h.groups as unknown[]).map((e) => {
        const entry = objectOf(e, "a home group");
        return { id: oneOf(entry.id, HOME_GROUPS, "a home group's id"), visible: entry.visible !== false };
      });
      if (!home.groups.some((e) => e.id === "needs_you" && e.visible)) fail("home.groups must list what waits for you, visible");
    }
    out.home = home as Layout["home"];
  }
  if (l.session !== undefined) {
    const s = objectOf(l.session, "session");
    keysOnly(s, ["meta", "approvalSheet"], "session");
    const session: Partial<Layout["session"]> = {};
    if (s.meta !== undefined) {
      if (!Array.isArray(s.meta) || s.meta.length > 3) fail("session.meta must be a list of at most 3 fields");
      session.meta = (s.meta as unknown[]).map((f) => oneOf(f, META, "session.meta entries"));
    }
    if (s.approvalSheet !== undefined) session.approvalSheet = typeof s.approvalSheet === "boolean" ? s.approvalSheet : fail("session.approvalSheet must be true or false");
    out.session = session as Layout["session"];
  }
  if (l.machine !== undefined) {
    const m = objectOf(l.machine, "machine");
    keysOnly(m, ["row"], "machine");
    if (m.row !== undefined) out.machine = { row: rowOf(m.row, "machine.row") };
  }
  if (l.wideFrom !== undefined) out.wideFrom = intIn(l.wideFrom, 480, 2000, "wideFrom");
  return out;
}

/** keys.json: command id → keystroke or null. */
export function keysOf(raw: unknown): Keys {
  const k = objectOf(raw, "keys");
  const out: Keys = {};
  for (const [id, value] of Object.entries(k)) {
    if (id === "$schema") continue;
    if (!KEY_IDS.includes(id) && !/^command:[a-z0-9][a-z0-9-]{0,63}$/.test(id)) fail(`keys has no command "${id}"`);
    if (value !== null && !(typeof value === "string" && KEYSTROKE.test(value))) fail(`keys: "${id}" must be keys like "mod+k", or null`);
    out[id as CommandId] = value as string | null;
  }
  const bound = Object.values(out).filter((v): v is string => !!v);
  if (new Set(bound).size !== bound.length) fail("keys: two commands share the same keys");
  return out;
}

/** A theme file: `{cssVars: {theme?, light?, dark?}}`, each token a string or number. */
export function themeOf(raw: unknown): ThemeOverrides {
  const t = objectOf(raw, "the theme");
  keysOnly(t, ["cssVars"], "the theme");
  const vars = objectOf(t.cssVars ?? {}, "cssVars");
  keysOnly(vars, ["theme", "light", "dark"], "cssVars");
  const out: ThemeOverrides = {};
  for (const part of ["theme", "light", "dark"] as const) {
    if (vars[part] === undefined) continue;
    const tokens = objectOf(vars[part], `cssVars.${part}`);
    for (const [name, value] of Object.entries(tokens)) {
      if (typeof value !== "string" && typeof value !== "number") fail(`cssVars.${part}.${name} must be a string or a number`);
    }
    out[part] = tokens as Record<string, string | number>;
  }
  return out;
}

/** The profile's `commands`. */
export function commandsOf(raw: unknown): UserCommand[] {
  if (raw === undefined) return [];
  if (!Array.isArray(raw) || raw.length > 100) fail("commands must be a list of at most 100");
  return (raw as unknown[]).map((c) => {
    const entry = objectOf(c, "a command");
    keysOnly(entry, ["id", "title", "run"], "a command");
    if (typeof entry.id !== "string" || !COMMAND.test(entry.id)) fail("a command's id must be lower case letters, digits and -");
    if (typeof entry.title !== "string" || !entry.title || entry.title.length > 80) fail(`command "${entry.id}" needs a title of 1 to 80 characters`);
    const run = objectOf(entry.run, `command "${entry.id}": run`);
    // `{"laelaps": [...]}` and `{"sm": [...]}` are the same program (UX-006c); `sm` runs either.
    for (const as of ["laelaps", "sm"] as const) {
      const args = run[as];
      if (Array.isArray(args) && args.length > 0 && args.every((a) => typeof a === "string")) {
        return { id: entry.id as string, title: entry.title as string, run: { sm: args as string[], as } };
      }
    }
    if (typeof run.prompt === "string" && run.prompt) {
      const target = run.session;
      if (target !== undefined && !(typeof target === "string" && /^(current|th_[A-Za-z0-9_-]{1,64})$/.test(target))) fail(`command "${entry.id}": session must be "current" or a session id`);
      return { id: entry.id as string, title: entry.title as string, run: { prompt: run.prompt, session: target as string | undefined } };
    }
    return fail(`command "${entry.id}": run must be {"laelaps": [...]}, {"sm": [...]} or {"prompt": "..."}`);
  });
}

// ---- contrast (the focus ring and text must stay visible, §9, §11.5) ----------------------------

const rgbOf = (hex: string): [number, number, number, number] | null => {
  const m = /^#([0-9a-f]{6})([0-9a-f]{2})?$/i.exec(hex);
  if (!m) return null;
  const n = parseInt(m[1], 16);
  return [(n >> 16) & 255, (n >> 8) & 255, n & 255, m[2] ? parseInt(m[2], 16) / 255 : 1];
};
const luminance = ([r, g, b]: number[]) => {
  const c = (v: number) => {
    const s = v / 255;
    return s <= 0.03928 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4;
  };
  return 0.2126 * c(r) + 0.7152 * c(g) + 0.0722 * c(b);
};
/** WCAG contrast of two `#rrggbb(aa)` colours, the first drawn over the second. */
export function contrast(front: string, back: string): number {
  const f = rgbOf(front);
  const b = rgbOf(back);
  if (!f || !b) return 21;
  const over = [0, 1, 2].map((i) => f[i] * f[3] + b[i] * (1 - f[3]));
  const [hi, lo] = [luminance(over), luminance(b)].sort((x, y) => y - x);
  return (hi + 0.05) / (lo + 0.05);
}

/** What in the theme shown now would not be seen: the focus ring under 3:1, or text under 4.5:1,
 * on the page, the sidebar or a raised surface. null when all is readable. */
export function unreadable(read: (name: string) => string = (name) => String(token(name as never))): string | null {
  for (const surface of ["background", "sidebar", "raised"]) {
    const back = read(surface);
    const ring = contrast(read("ring"), back);
    if (ring < 3) return `the focus ring (ring) on ${surface} is ${ring.toFixed(2)}:1; it needs at least 3:1`;
    for (const text of ["foreground", "muted-foreground"]) {
      const ratio = contrast(read(text), back);
      if (ratio < 4.5) return `${text} on ${surface} is ${ratio.toFixed(2)}:1; text needs at least 4.5:1`;
    }
  }
  return null;
}

// ---- applying ----------------------------------------------------------------------------------

/** The theme applied now, to go back to when a new one is refused. */
let shownTheme: { overrides: ThemeOverrides | null; fontScale: number } = { overrides: null, fontScale: 1 };
/** The profile's own settings (before the in-app appearance). */
let profileSettings: Settings = defaultSettings;

function setThemeLayer(overrides: ThemeOverrides | null, fontScale: number): string | null {
  const error = applyTheme(overrides, fontScale);
  if (error) return error;
  const hidden = overrides ? unreadable() : null;
  if (hidden) {
    applyTheme(shownTheme.overrides, shownTheme.fontScale);
    return hidden;
  }
  shownTheme = { overrides, fontScale };
  return null;
}

/** Applies a profile document layer by layer; returns the problems (each layer that was skipped).
 * `null` puts every layer back to the built-in defaults. */
export function applyProfile(raw: unknown, where = "your UI profile"): string[] {
  const problems: string[] = [];
  const layer = <T>(name: string, run: () => T, fallback: T): T => {
    try {
      return run();
    } catch (error) {
      problems.push(`${name}: ${error instanceof Error ? error.message : String(error)}`);
      return fallback;
    }
  };
  if (raw !== null && !(isObject(raw) && raw.version === 1)) {
    problems.push(`${where} is not a version 1 UI profile`);
    raw = null;
  }
  const p = (raw ?? {}) as Json;
  const s = layer("settings.json", () => settingsOf(p.settings), defaultSettings);
  profileSettings = s;
  applySettings({ ...s, appearance: appearances.over(s), view: views.over(s) });

  // Theme: the built-in one, or the one settings name, with the type scale.
  layer(
    s.theme === "default" ? "theme" : `themes/${s.theme}.json`,
    () => {
      let overrides: ThemeOverrides | null = null;
      if (s.theme !== "default") {
        const doc = isObject(p.themes) ? p.themes[s.theme] : undefined;
        if (doc === undefined) fail(`settings name the theme "${s.theme}", which is not there`);
        overrides = themeOf(doc);
      }
      const error = setThemeLayer(overrides, s.fontScale);
      if (error) fail(`${error}. The theme shown stays`);
    },
    undefined,
  );

  layer(
    `layouts/${s.layout}.json`,
    () => {
      const doc = isObject(p.layouts) ? p.layouts[s.layout] : undefined;
      if (doc === undefined) {
        if (s.layout !== "main") fail(`settings name the layout "${s.layout}", which is not there`);
        applyLayout(null);
        return;
      }
      applyLayout(layoutOf(doc));
    },
    undefined,
  );
  userCommands.set(layer("commands", () => commandsOf(p.commands), []));
  ownCommands.set(new Set(untracked(paletteCommands).map((c) => c.id)));
  // After the commands: one named like an action has only the keys it was given.
  layer("keys.json", () => applyKeys(p.keys === undefined ? null : keysOf(p.keys)), undefined);
  return problems;
}

const report = (problems: string[]) => {
  for (const problem of problems) toast(`Skipped ${problem}`);
};

// ---- what is chosen in the app -----------------------------------------------------------------------

/** Something chosen in the app that a profile can say too. It is kept on the device with the profile
 * version (etag) it was chosen over, and wins until a new version names it. */
function choice<K extends "appearance" | "view">(name: K, key: string, all: readonly Settings[K][]) {
  let chosen: { value: Settings[K]; over: string | null } | null = null;
  let named = false;
  const keep = async (): Promise<void> => {
    try {
      await Storage.setItem(key, JSON.stringify({ [name]: chosen!.value, over: chosen!.over }));
    } catch {
      // kept while the app runs
    }
  };
  return {
    over: (s: Settings): Settings[K] => (chosen && (chosen.over === (profileInfo()?.etag ?? null) || !named) ? chosen.value : s[name]),
    /** Somebody said which: here, or in the profile. */
    said: () => !!chosen || named,
    async read(): Promise<void> {
      try {
        const raw = await Storage.getItem(key);
        const kept = (all as readonly unknown[]).includes(raw) ? { [name]: raw } : JSON.parse(raw ?? "null");
        chosen = kept && all.includes(kept[name]) ? { value: kept[name], over: kept.over ?? null } : null;
      } catch {
        chosen = null;
      }
    },
    async set(value: Settings[K]): Promise<void> {
      chosen = { value, over: profileInfo()?.etag ?? null };
      applySettings({ ...settings(), [name]: value });
      await keep();
    },
    /** The version it was chosen over is `etag` now, and only something else in it changed. */
    carry(etag: string): void {
      if (!chosen || chosen.over !== (profileInfo()?.etag ?? null)) return;
      chosen = { ...chosen, over: etag };
      void keep();
    },
    /** Somebody else signs in here next. */
    forget(): void {
      chosen = null;
      named = false;
      void Storage.removeItem(key).catch(() => {});
    },
    /** A new profile version arrived: it decides again if it names this. */
    newVersion(raw: unknown, etag: string | null): void {
      named = isObject(raw) && isObject(raw.settings) && raw.settings[name] !== undefined;
      // A choice made over this very version (the cached one at launch) stands.
      if (named && chosen && chosen.over !== etag) {
        chosen = null;
        void Storage.removeItem(key).catch(() => {});
      }
    },
  };
}

const appearances = choice("appearance", "sm.appearance", ["system", "dark", "light"]);
const views = choice("view", "laelaps.view", ["full", "focused"]);
const choices = [appearances, views];

/** Settings' System / Dark / Light and the palette: wins over the profile until its next version. */
export const setAppearance = (appearance: Appearance): Promise<void> => appearances.set(appearance);

/** Whether anybody said yet how much to show. */
export const viewSaid = () => views.said();

/** Focused or Full (IDEA-028). It holds here at once, and goes into the person's profile, so that their other
 * devices have it too; a local UI folder has its own settings.json for that. */
export async function setView(view: Detail): Promise<void> {
  await views.set(view);
  if (safeMode() || profileInfo()?.source === "folder") return;
  const failed = () => toast("Kept on this device. Your other devices keep what they show.");
  // Without a version here there may still be one on the hub, which must not be written over unseen.
  if (!profileInfo()) {
    if ((await refreshProfile()) === "unknown") return void failed();
    await views.set(view);
  }
  for (const last of [false, true]) {
    const over = profileInfo();
    const own = isObject(stored) ? stored : { version: 1 };
    const profile = { ...own, settings: { ...(isObject(own.settings) ? own.settings : {}), view } };
    try {
      const put = await request<Omit<Cached, "profile">>("PUT", "/v1/ui/profile", { body: profile, ifMatch: over?.etag });
      for (const each of choices) each.carry(put.etag);
      await took({ ...put, profile }, true);
      return;
    } catch (error) {
      // Another device changed it meanwhile: once more, over what it is now.
      if (last || !(error instanceof ApiError) || error.status !== 412) return void failed();
      await refreshProfile();
      await views.set(view);
    }
  }
}

// ---- loading ------------------------------------------------------------------------------------

const CACHE_KEY = "sm.uiProfile";
type Cached = { profile: unknown; version: number; updated_at_ms: number; etag: string };

let stopWatch: (() => void) | null = null;
let announced = "";
/** The profile that is applied, as it came. */
let stored: unknown = null;

function applyFrom(raw: unknown, info: ProfileInfo | null, quiet: boolean): void {
  const changed = (info?.etag ?? "") !== (profileInfo()?.etag ?? "");
  if (changed) for (const each of choices) each.newVersion(raw, info?.etag ?? null);
  stored = raw;
  profileInfo.set(info);
  const problems = applyProfile(raw, info?.source === "folder" ? "the UI folder" : "your UI profile");
  report(problems);
  // Said once per new version, not on every refresh (§9: polite, not chatty).
  if (info && !quiet && changed && announced !== info.etag) {
    announced = info.etag;
    announce("UI profile applied");
  }
}

/** Whether the app was started in safe mode: `?safe` (or `&safe`) on the web address, or
 * `LAELAPS_UI_SAFE=1` (the old name `SM_UI_SAFE` too) on a local host (`laelaps ui --safe`). */
export function safeRequested(): boolean {
  if (platform.os === "web") return /[?&]safe(=[^&#]*)?(&|#|$)/.test(UrlScheme.url() ?? "");
  try {
    const value = process.env.LAELAPS_UI_SAFE || process.env.SM_UI_SAFE || "";
    return value !== "" && value !== "0";
  } catch {
    return false;
  }
}

const fingerprint = (text: string) => {
  let h = 0x811c9dc5;
  for (let i = 0; i < text.length; i += 1) h = Math.imul(h ^ text.charCodeAt(i), 0x01000193) >>> 0;
  return h.toString(16);
};

function applyBundle(bundle: Bundle, path: string, quiet: boolean): void {
  for (const problem of bundle.problems) toast(`Skipped ${problem}`);
  applyFrom(bundle.profile, { source: "folder", path, etag: `folder-${fingerprint(JSON.stringify(bundle.profile))}` }, quiet);
}

/** At launch, before anything is drawn from the network: safe mode, else the local folder (local
 * hosts), else the profile cached from the hub. */
export async function loadUi(checkSafe = true): Promise<void> {
  await Promise.all(choices.map((each) => each.read()));
  if (checkSafe && safeRequested()) {
    // Safe mode: no profile and no mods.
    safeMode.set(true);
    stopMods();
    applyFrom(null, null, true);
    return;
  }
  if (localHost()) {
    const place = await findFolder();
    const path = place?.path ?? null;
    const bundle = path ? await assemble(path) : null;
    if (bundle && place?.legacy) toast("Your UI folder is still at ~/.config/sprite-machine/ui. Run laelaps ui migrate to move it.");
    if (path && bundle) {
      applyBundle(bundle, path, true);
      // Mods (UX-005): from the same folder, polled on their own; never from the hub.
      await startMods(path);
      stopWatch = watchFolder(path, bundle.stamp, (next) => {
        if (next) applyBundle(next, path, false);
        else {
          // The folder went away: back to the hub's copy, and no mods.
          stopWatch?.();
          stopWatch = null;
          stopMods();
          applyFrom(null, null, true);
          void refreshProfile();
        }
      });
      return;
    }
  }
  try {
    const cached = JSON.parse((await Storage.getItem(CACHE_KEY)) ?? "null") as Cached | null;
    if (cached && typeof cached.etag === "string") {
      applyFrom(cached.profile, { source: "hub", version: cached.version, updatedAt: cached.updated_at_ms, etag: cached.etag }, true);
      return;
    }
  } catch {
    // a cache that does not read is no cache
  }
  applyFrom(null, null, true);
}

/** The hub's copy, if it changed: `GET /v1/ui/profile` with `If-None-Match`. A 304 changes
 * nothing; a 404 means the defaults; a failure keeps what is shown, and what the hub has is "unknown". */
export async function refreshProfile(): Promise<"known" | "unknown"> {
  if (safeMode() || profileInfo()?.source === "folder") return "unknown";
  const base = hub();
  const token = session()?.token;
  if (!base || !token) return "unknown";
  const current = profileInfo();
  const headers: Record<string, string> = { authorization: `Bearer ${token}`, accept: "application/json" };
  if (current?.source === "hub") headers["if-none-match"] = `"${current.etag}"`;
  let reply: Response;
  try {
    reply = await fetch(`${base}/v1/ui/profile`, { headers });
  } catch {
    return "unknown";
  }
  if (reply.status === 304) return "known";
  if (reply.status === 404) {
    await Storage.removeItem(CACHE_KEY).catch(() => {});
    if (current) applyFrom(null, null, true);
    return "known";
  }
  if (!reply.ok) return "unknown";
  let body: Cached;
  try {
    body = (await reply.json()) as Cached;
  } catch {
    return "unknown";
  }
  if (!body || typeof body.etag !== "string") return "unknown";
  if (current?.source !== "hub" || current.etag !== body.etag) await took(body, false);
  return "known";
}

/** This is the hub's copy now. */
async function took(body: Cached, quiet: boolean): Promise<void> {
  applyFrom(body.profile, { source: "hub", version: body.version, updatedAt: body.updated_at_ms, etag: body.etag }, quiet);
  try {
    await Storage.setItem(CACHE_KEY, JSON.stringify(body));
  } catch {
    // too big for storage: it is applied, and fetched again next launch
  }
}

export const REFRESH_MS = 5 * 60 * 1000;

/** Signed in: fetch now, when the app comes back to the front, and every 5 minutes while in front.
 * Returns a function that stops it. */
export function startProfileSync(lifecycle: () => string): () => void {
  // Called from a component: the effect runs now (the first fetch) and each time the app comes back
  // to the front.
  let last = "";
  effect(() => {
    const now = lifecycle();
    if (now === "active" && last !== "active") untracked(() => void refreshProfile());
    last = now;
  });
  const slow = setInterval(() => {
    if (lifecycle() !== "background") void refreshProfile();
  }, REFRESH_MS);
  return () => clearInterval(slow);
}

/** "Reset my UI profile": the hub's copy is deleted and the defaults apply. */
export async function resetProfile(): Promise<boolean> {
  try {
    await request("DELETE", "/v1/ui/profile");
  } catch (error) {
    toast(error instanceof ApiError ? `Could not reset (${error.status}). Try again.` : "No connection. Try again.");
    return false;
  }
  await Storage.removeItem(CACHE_KEY).catch(() => {});
  if (profileInfo()?.source !== "folder") applyFrom(null, null, true);
  toast("Your UI is back to the defaults.");
  return true;
}

/** Signed out: the next person starts from the defaults. */
export async function forgetProfile(): Promise<void> {
  views.forget();
  await Storage.removeItem(CACHE_KEY).catch(() => {});
  if (profileInfo()?.source === "hub") applyFrom(null, null, true);
}

/** Leaves safe mode: the address loses `?safe` on the web, then the profile loads as at launch. */
export async function leaveSafeMode(): Promise<void> {
  if (platform.os === "web") {
    try {
      const url = new URL(UrlScheme.url() ?? "");
      url.searchParams.delete("safe");
      UrlScheme.setUrl(url.toString());
    } catch {
      // no address to clean
    }
  }
  safeMode.set(false);
  await loadUi(false);
  await refreshProfile();
}

// ---- palette commands ---------------------------------------------------------------------------

/** Commands that run `sm` show only where `sm` runs (the terminal and the desktop windows); on the
 * web and phones they are hidden. */
export const canRunSm = () => localHost();

/** The commands the palette shows here. */
export const paletteCommands = () => userCommands().filter((c) => !("sm" in c.run) || canRunSm());

export async function runCommand(command: UserCommand): Promise<void> {
  if ("sm" in command.run) {
    if (!canRunSm()) return;
    try {
      const out = await process.run("sm", command.run.sm, { timeoutMs: 60_000 });
      toast(out.code === 0 ? `${command.title}: done` : `${command.title}: sm exited with ${out.code}`);
    } catch (error) {
      toast(`${command.title}: ${error instanceof Error ? error.message : "sm could not run"}`);
    }
    return;
  }
  const r = route();
  const target = !command.run.session || command.run.session === "current" ? (r.name === "thread" ? r.id : "") : command.run.session;
  if (!target) {
    toast("Open a session first.");
    return;
  }
  await enqueue(target, { task_id: newId("tk"), message_id: newId("msg"), parts: [{ type: "text", text: command.run.prompt }] }, command.run.prompt);
  const outcome = (await flushOutbox()).values().next().value;
  const thread = threads().find((t) => t.thread_id === target);
  const name = thread ? titleOf(thread) : target;
  toast(outcome?.state === "failed" ? `That didn't go through (${outcome.status}).` : `Sent to ${name}.`);
}
