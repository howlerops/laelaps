// The UI in use: the layout, settings and keys signals the screens read, and the theme applied with
// nsh's setTheme. ./profile.ts feeds a person's profile (standard §11: the hub's copy, or the
// folder on a local host) through these, one layer at a time; ./defaults.ts is what each layer
// starts from.

import { keymap, platform, setColorScheme, setTheme, signal, Storage, type Theme, untracked, windowSize } from "nsh";
import baseTheme from "../theme.json";
import { actionKeys, type CommandId, defaultKeys, defaultLayout, defaultSettings, type Keys, type Layout, type Settings } from "./defaults";

export const layout = signal<Layout>(defaultLayout);
export const settings = signal<Settings>(defaultSettings);
/** The person sees their ideas and what waits for them, and the rest a press away. Every screen asks this, and
 * none of them takes a way to do something with it. */
export const focused = () => settings().view === "focused";
/** The shortcuts (command id → keystroke, `null`: unbound): the defaults with a person's keys over them. */
export const keys = signal<Keys>(defaultKeys);
/** The sidebar is folded away (wide layout only); the toggle sits in the sidebar's header and in
 * the main pane's header while it is folded. */
export const sidebarHidden = signal(false);

/** Two panes (sidebar + main) at the layout's `wideFrom` and above; a navigation stack below. */
export const wide = () => windowSize().width >= layout().wideFrom;

/** The side panel beside a task (its steps, changed files and pull requests): on unless this device
 * turned it off, and shown only where there is room for it. */
export const sidePanel = signal(true);
const PANEL_KEY = "laelaps.side_panel";
export const loadSidePanel = async (): Promise<void> => {
  sidePanel.set((await Storage.getItem(PANEL_KEY).catch(() => null)) !== "off");
};
export const setSidePanel = (on: boolean): void => {
  sidePanel.set(on);
  void Storage.setItem(PANEL_KEY, on ? "on" : "off").catch(() => {});
};
/** Room for the sidebar, the conversation and the panel. */
export const roomForPanel = () => wide() && windowSize().width >= 1200;

/** The ids of the person's own palette commands that work here (profile.ts). Theirs win over an action of that name. */
export const ownCommands = signal<ReadonlySet<string>>(new Set());

/** A command's keystroke, "" when it has none. */
export const keyOf = (id: CommandId): string => keys()[id] ?? "";

/** For a box of several lines whose words go somewhere: Return sends them where there is a keyboard, and
 * Shift+Return is a new line. A phone has the button, and Return stays a new line. */
export const sends = (run: () => void) => (platform.desktop ? { submitBehavior: "submit" as const, onSubmit: run } : {});

/** A command's keystroke as this platform shows it ("⌘K" on a Mac, browsers on a Mac included;
 * "Ctrl+K" elsewhere); "" when it is unbound. nsh's keymap.label reads the platform, and in a
 * browser the OS it runs on. */
export function keyLabel(id: CommandId): string {
  const keystroke = keyOf(id);
  if (!keystroke) return "";
  try {
    return keymap.label(keystroke);
  } catch {
    return "";
  }
}

/** Binds a command's keystroke for as long as the component that calls it; an unbound command, or
 * a keystroke nsh cannot read (a bad keys file), binds nothing rather than breaking the screen. */
export function bindKey(id: CommandId, run: () => void, options?: { when?: "always" | "notEditing"; repeat?: boolean }): () => void {
  const keystroke = keyOf(id);
  if (!keystroke) return () => {};
  try {
    return keymap.bind(keystroke, () => run(), options);
  } catch {
    return () => {};
  }
}

export function applySettings(next: Settings): void {
  settings.set(next);
  setColorScheme(next.appearance);
}

type TokenSet = Record<string, string | number>;
export type ThemeOverrides = { theme?: TokenSet; light?: TokenSet; dark?: TokenSet };

/** The theme's type steps (`text-*`), which `fontScale` multiplies. */
const scaled = (tokens: TokenSet, fontScale: number): TokenSet => {
  if (fontScale === 1) return tokens;
  const out: TokenSet = { ...tokens };
  for (const [name, value] of Object.entries(tokens)) {
    if (!name.startsWith("text-")) continue;
    const px = typeof value === "number" ? value : /^(\d+(?:\.\d+)?)px$/.exec(String(value))?.[1];
    if (px !== undefined && px !== null) out[name] = `${Math.round(Number(px) * fontScale * 100) / 100}px`;
  }
  return out;
};

/** The built-in theme with `overrides` over it and its type steps times `fontScale`, applied with
 * setTheme. A value nsh cannot read throws a TypeError inside setTheme and the theme shown stays
 * (standard §11.5); the error is returned. */
export function applyTheme(overrides: ThemeOverrides | null, fontScale = 1): string | null {
  if (!overrides && fontScale === 1) {
    setTheme(null);
    return null;
  }
  const base = (baseTheme as Theme).cssVars;
  const merged: Theme = {
    cssVars: {
      theme: scaled({ ...base.theme, ...overrides?.theme }, fontScale),
      light: { ...base.light, ...overrides?.light },
      dark: { ...base.dark, ...overrides?.dark },
    },
  };
  try {
    setTheme(merged);
    return null;
  } catch (error) {
    return error instanceof Error ? error.message : String(error);
  }
}

/** A layout over the defaults: a missing key keeps its default. */
export function applyLayout(next: Partial<Layout> | null): void {
  if (!next) {
    layout.set(defaultLayout);
    return;
  }
  layout.set({
    ...defaultLayout,
    ...next,
    sidebar: { ...defaultLayout.sidebar, ...next.sidebar },
    home: { ...defaultLayout.home, ...next.home },
    session: { ...defaultLayout.session, ...next.session },
    machine: { ...defaultLayout.machine, ...next.machine },
  });
}

/** The person's keys over the defaults (`null` unbinds a command). */
export function applyKeys(next: Keys | null): void {
  const taken = new Set(Object.values(next ?? {}));
  const own = untracked(ownCommands);
  // What an action starts with gives way to a command the person gave the same keys, and is not for a
  // command of theirs with its name.
  const free = Object.entries(defaultKeys).filter(([id, stroke]) => !(id in actionKeys && (taken.has(stroke) || own.has(id.replace(/^command:/, "")))));
  keys.set({ ...Object.fromEntries(free), ...next });
}
