// The built-in UI profile (docs/ux/standard.md §11): what a person's layout, settings and keys
// start from. The values are ui/schema/defaults/*.json, the same files the hub checks profiles
// against and `sm ui init` writes, imported here so there is one source; this file only adds their
// types. The theme's defaults are ui/theme.json (nsh.json "theme"; ui/schema/defaults/theme.json is
// a copy the hub's tests keep equal).

import { ACTIONS, type Action } from "../actionList";
import keysJson from "../schema/defaults/keys.json";
import layoutJson from "../schema/defaults/layout.json";
import settingsJson from "../schema/defaults/settings.json";

/** A sidebar section the app draws: the "Needs you" list, or the machines with their sessions. (The
 * schema reserves more ids, `sessions`, `pinned`, `tasks`, `flows`, for later; the app skips them.) */
export type SidebarSectionId = "needs-you" | "machines";
/** A group of the phone home: the thread states, then the machines. */
export type HomeGroupId = "needs_you" | "working" | "idle" | "done" | "failed" | "machines";
/** What a row can show, in the order given (`branch`, `path` and `agent` are in the schema; rows
 * show them where the hub sends them). */
export type RowField = "status" | "tile" | "title" | "subtitle" | "machine" | "age" | "pill" | "branch" | "path" | "agent";

export type Layout = {
  sidebar: {
    /** Points; the person can drag it between `minWidth` and `maxWidth`. */
    width: number;
    minWidth: number;
    maxWidth: number;
    sections: { id: SidebarSectionId; visible: boolean }[];
    /** The fields of a session row in the sidebar. */
    row: RowField[];
  };
  home: {
    /** The phone home's groups, in order. */
    groups: { id: HomeGroupId; visible: boolean }[];
    /** The fields of a session row on the phone home. */
    row: RowField[];
  };
  session: {
    /** What the mono line under a session's title names, in order ("path · machine · agent"). */
    meta: SessionMetaField[];
    /** Phones: an open approval comes up as a bottom sheet over the transcript. */
    approvalSheet: boolean;
  };
  machine: {
    /** The fields of a session row on a machine's page. */
    row: RowField[];
  };
  /** Below this width (points) the app is a navigation stack; at or above it, two panes. */
  wideFrom: number;
};

/** What a session header's mono line can name. */
export type SessionMetaField = "path" | "machine" | "agent";

/** A command that has a shortcut (§11's `keys.json`: command id → keystroke, in nsh keymap syntax;
 * `mod` is Command on Apple keyboards, Control elsewhere). The ids are the schema's
 * (ui/schema/keys.json) plus the app's own `session.send`; `command:<id>` names a palette command
 * from the profile's `commands`. */
export type CommandId =
  | "palette"
  | "search"
  | "session.new"
  | "session.approve"
  | "session.deny"
  | "session.interrupt"
  | "session.next"
  | "session.prev"
  | "needs-you.next"
  | "needs-you.prev"
  | "sidebar.toggle"
  | "pane.toggle"
  | "theme.toggle"
  | "settings"
  | "help"
  | "sign-out"
  | "session.send"
  | `command:${string}`;

/** Command id → keystroke; `null` unbinds it. */
export type Keys = Partial<Record<CommandId, string | null>>;

export type Appearance = "system" | "dark" | "light";
export type Detail = "full" | "focused";

/** settings.json (ui/schema/settings.json), every key filled in. */
export type Settings = {
  appearance: Appearance;
  /** "default" (the built-in theme) or a key of the profile's `themes`. */
  theme: string;
  /** "main" (the built-in layout unless the profile has one by that name) or a key of `layouts`. */
  layout: string;
  density: "compact" | "comfortable";
  /** Multiplies every text size (the theme's `text-*` steps). */
  fontScale: number;
  /** Kept for when the app plays sounds; nothing plays yet. */
  sounds: boolean;
  times: "relative" | "absolute";
  /** How much is on the screen (IDEA-028); never what a person may do. */
  view: Detail;
};

export const defaultLayout = layoutJson as Layout;

/** The keys that the actions of ui/actionList.ts start with. */
export const actionKeys: Keys = Object.fromEntries(Object.entries<Action>(ACTIONS).flatMap(([id, { keys }]) => (keys ? [[`command:${id}`, keys]] : [])));

/** The schema's defaults (ui/schema/defaults/keys.json), the app's own `session.send` and the actions'
 * keys, which are not in that file. `session.approve` / `.deny` only act while an approval card has the focus. */
export const defaultKeys: Keys = { ...(keysJson as Keys), "session.send": "mod+enter", ...actionKeys };

export const defaultSettings = settingsJson as Settings;
