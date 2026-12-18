// The built-in UI profile (docs/ux/standard.md §11): what the layout and settings files start from.
// Everything here is plain JSON-able data, so phase 3 can write it out as the defaults of
// `~/.config/sprite-machine/ui/` and read a person's own files over it. The theme's defaults are
// ui/theme.json (nsh.json "theme").

/** A sidebar section: the "Needs you" list, or the machines with their sessions. */
export type SidebarSectionId = "needs-you" | "machines";
/** A group of the phone home: the thread states, then the machines. */
export type HomeGroupId = "needs_you" | "working" | "idle" | "done" | "failed" | "machines";
/** What a row can show, in the order given. */
export type RowField = "status" | "tile" | "title" | "subtitle" | "machine" | "age" | "pill";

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

/** A command of the palette that has a shortcut (the `keys.json` of §11: command id → keystroke, in
 * nsh keymap syntax; `mod` is Command on Apple keyboards, Control elsewhere). */
export type CommandId = "palette" | "next-needs-you" | "previous-needs-you" | "toggle-sidebar" | "send" | "allow" | "deny";

export type Appearance = "system" | "dark" | "light";

export type Settings = {
  appearance: Appearance;
};

export const defaultLayout: Layout = {
  sidebar: {
    width: 260,
    minWidth: 220,
    maxWidth: 360,
    sections: [
      { id: "needs-you", visible: true },
      { id: "machines", visible: true },
    ],
    row: ["status", "title", "pill", "age"],
  },
  home: {
    groups: [
      { id: "needs_you", visible: true },
      { id: "working", visible: true },
      { id: "idle", visible: true },
      { id: "done", visible: true },
      { id: "failed", visible: true },
      { id: "machines", visible: true },
    ],
    row: ["status", "title", "subtitle", "machine", "age"],
  },
  session: {
    meta: ["path", "machine", "agent"],
    approvalSheet: true,
  },
  machine: {
    row: ["status", "title", "subtitle", "pill", "age"],
  },
  wideFrom: 900,
};

export const defaultKeys: Record<CommandId, string> = {
  palette: "mod+k",
  "next-needs-you": "alt+j",
  "previous-needs-you": "alt+k",
  "toggle-sidebar": "mod+\\",
  send: "mod+enter",
  // Only while an approval card has the focus (standard §6 ApprovalCard).
  allow: "a",
  deny: "d",
};

export const defaultSettings: Settings = {
  appearance: "dark",
};
