// The one status vocabulary (docs/ux/standard.md §3): every list, dot and pill takes its state from
// here, so the hub's thread and presence states map to the same six words everywhere.

import type { Machine, ThreadRow, Workspace } from "./hub";

export type Status = "needs_you" | "working" | "idle" | "done" | "failed" | "offline";

/** The order lists group by. */
export const STATUS_ORDER: Status[] = ["needs_you", "working", "idle", "done", "failed", "offline"];

export type StatusInfo = {
  /** What a person reads ("Needs you"); also the group heading. */
  label: string;
  /** How the dot is drawn. */
  dot: "filled" | "pulse" | "hollow" | "check";
  /** The colour token of the dot. */
  tone: "attention" | "working" | "muted-foreground" | "destructive" | "subtle";
  /** The pill shown beside the row, if any ("Needs you"). */
  pill: string | null;
  /** The terminal's glyph for the dot. */
  glyph: string;
};

export const STATUS: Record<Status, StatusInfo> = {
  needs_you: { label: "Needs you", dot: "filled", tone: "attention", pill: "Needs you", glyph: "●" },
  working: { label: "Working", dot: "pulse", tone: "working", pill: null, glyph: "◐" },
  idle: { label: "Idle", dot: "hollow", tone: "muted-foreground", pill: null, glyph: "○" },
  done: { label: "Done", dot: "check", tone: "muted-foreground", pill: null, glyph: "✓" },
  failed: { label: "Failed", dot: "filled", tone: "destructive", pill: null, glyph: "●" },
  offline: { label: "Offline", dot: "hollow", tone: "subtle", pill: null, glyph: "○" },
};

/** A thread's state: an open approval always means it needs you. */
export function threadStatus(thread: Pick<ThreadRow, "status" | "pending_interrupts">): Status {
  if ((thread.pending_interrupts ?? []).length > 0) return "needs_you";
  switch (thread.status) {
    case "needs_you":
    case "waiting":
      return "needs_you";
    case "running":
    case "working":
      return "working";
    case "done":
    case "completed":
      return "done";
    case "failed":
    case "cancelled":
    case "error":
      return "failed";
    default:
      return "idle";
  }
}

/** A machine's presence in the same words: online is a working dot labelled "Online". */
export type Presence = { status: Status; label: string; online: boolean };

export function machinePresence(machine: Pick<Machine, "presence"> | undefined): Presence {
  const state = machine?.presence?.state ?? "unknown";
  if (state === "online") return { status: "working", label: "Online", online: true };
  if (state === "asleep") return { status: "idle", label: "Asleep", online: false };
  return { status: "offline", label: "Offline", online: false };
}

/** A cloud workspace's run state in the same words: running works, queued waits, stopped is off. */
export function workspacePresence(workspace: Pick<Workspace, "run_state"> | undefined): Presence {
  const state = workspace?.run_state ?? "";
  if (state === "running") return { status: "working", label: "Running", online: true };
  if (state === "queued") return { status: "idle", label: "Queued", online: false };
  if (state === "stopped") return { status: "offline", label: "Stopped", online: false };
  return { status: "offline", label: "Unknown", online: false };
}

/** The plain-words line under a row ("Waiting for permission: Allow pnpm db:migrate", "Working"). */
export function statusLine(thread: ThreadRow): string {
  const status = threadStatus(thread);
  if (status === "needs_you") {
    const first = (thread.pending_interrupts ?? [])[0];
    return first?.title ? first.title : "Waiting for you";
  }
  if (thread.status === "cancelled") return "Cancelled";
  return STATUS[status].label;
}

/** "now", "4m", "2h", "3d" (standard §8); "" without a time. */
export function age(iso: string | undefined | null, now = Date.now()): string {
  if (!iso) return "";
  const then = Date.parse(iso);
  if (Number.isNaN(then)) return "";
  const seconds = Math.max(0, Math.round((now - then) / 1000));
  if (seconds < 60) return "now";
  const minutes = Math.floor(seconds / 60);
  if (minutes < 60) return `${minutes}m`;
  const hours = Math.floor(minutes / 60);
  if (hours < 24) return `${hours}h`;
  return `${Math.floor(hours / 24)}d`;
}

/** A row's time as the person's settings ask (§11 `times`): an age ("4m"), or a clock time ("14:05";
 * the date when it is not today). */
export function rowTime(iso: string | undefined | null, times: "relative" | "absolute", now = Date.now()): string {
  if (times === "relative") return age(iso, now);
  if (!iso) return "";
  const then = new Date(iso);
  if (Number.isNaN(then.getTime())) return "";
  const pad = (n: number) => String(n).padStart(2, "0");
  const today = new Date(now).toDateString() === then.toDateString();
  return today ? `${pad(then.getHours())}:${pad(then.getMinutes())}` : `${then.getFullYear()}-${pad(then.getMonth() + 1)}-${pad(then.getDate())}`;
}

/** Groups threads by state, in STATUS_ORDER, leaving out empty groups. */
export function groupThreads(threads: ThreadRow[]): { status: Status; threads: ThreadRow[] }[] {
  const groups = new Map<Status, ThreadRow[]>();
  for (const thread of threads) {
    const status = threadStatus(thread);
    groups.set(status, [...(groups.get(status) ?? []), thread]);
  }
  return STATUS_ORDER.filter((s) => groups.has(s)).map((status) => ({ status, threads: groups.get(status)! }));
}
