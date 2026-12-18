// The UI profile in use: the layout and settings signals the shell reads, and the theme applied
// with nsh's setTheme. Phase 3 feeds a person's own files (standard §11) through `applyProfile`;
// for now the defaults (./defaults.ts) and the appearance setting kept in storage are all there is.

import { setColorScheme, setTheme, signal, Storage, type Theme, windowSize } from "nsh";
import baseTheme from "../theme.json";
import { type Appearance, defaultLayout, defaultSettings, type Layout, type Settings } from "./defaults";

export const layout = signal<Layout>(defaultLayout);
export const settings = signal<Settings>(defaultSettings);

/** Two panes (sidebar + main) at the layout's `wideFrom` and above; a navigation stack below. */
export const wide = () => windowSize().width >= layout().wideFrom;

const APPEARANCE_KEY = "sm.appearance";

/** Reads the stored appearance and applies it (default dark, standard §1). */
export async function loadSettings(): Promise<void> {
  let stored: string | null = null;
  try {
    stored = await Storage.getItem(APPEARANCE_KEY);
  } catch {
    stored = null;
  }
  const appearance = stored === "system" || stored === "light" || stored === "dark" ? stored : defaultSettings.appearance;
  applySettings({ ...settings(), appearance });
}

export function applySettings(next: Settings): void {
  settings.set(next);
  setColorScheme(next.appearance);
}

export async function setAppearance(appearance: Appearance): Promise<void> {
  applySettings({ ...settings(), appearance });
  await Storage.setItem(APPEARANCE_KEY, appearance);
}

type TokenSet = Record<string, string | number>;
export type ThemeOverrides = { theme?: TokenSet; light?: TokenSet; dark?: TokenSet };

/** The built-in theme with `overrides` over it, applied with setTheme. A value nsh cannot read
 * throws inside setTheme and the theme shown stays (standard §11.5); the error is returned. */
export function applyTheme(overrides: ThemeOverrides | null): string | null {
  if (!overrides) {
    setTheme(null);
    return null;
  }
  const base = (baseTheme as Theme).cssVars;
  const merged: Theme = {
    cssVars: {
      theme: { ...base.theme, ...overrides.theme },
      light: { ...base.light, ...overrides.light },
      dark: { ...base.dark, ...overrides.dark },
    },
  };
  try {
    setTheme(merged);
    return null;
  } catch (error) {
    return error instanceof Error ? error.message : String(error);
  }
}

/** Shallow-merges a layout over the defaults: a missing key keeps its default. */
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
  });
}
